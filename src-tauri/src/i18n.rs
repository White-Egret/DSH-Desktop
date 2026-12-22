//! 轻量双语支持（zh / en）。
//!
//! 设计：所有「用户可见」的 Rust 侧文案（启动器日志、状态消息、错误提示、
//! 托盘菜单、引导向导输出）都收敛为模板 key，模板里用 {0} {1} … 占位。
//! 语言在 Desktop 启动时由 lib.rs 从配置读入（i18n::set_lang），
//! 保存设置时也会即时切换（托盘菜单文字同步刷新）。
//! 注意：DSH 自身 stdout/stderr 属于第三方程序的输出，本模块不翻译。

use std::sync::atomic::{AtomicBool, Ordering};

static IS_EN: AtomicBool = AtomicBool::new(false);

pub fn set_lang(lang: &str) {
    IS_EN.store(lang.trim().eq_ignore_ascii_case("en"), Ordering::SeqCst);
}

pub fn is_en() -> bool {
    IS_EN.load(Ordering::SeqCst)
}

/// 取模板（含 {0}/{1}… 占位符）。所有调用点 key 已核对存在；
/// 未知 key 返回静态标记串，便于日志里直接暴露拼写问题。
pub fn t(key: &str) -> &'static str {
    let en = is_en();
    match key {
        // ---------- 启动 / 状态 ----------
        // 开机自启的等待秒数来自 process.rs 的 AUTOSTART_DELAY_SECS（现为 15），文案不写死数字
        "err_status_locked" => if en { "Cannot start: current DSH status is \"{0}\"" } else { "当前 DSH 状态为「{0}」，无法重复启动" },
        "log_autostart_wait" => if en { "[launcher] Autostart triggered: waiting {0} s first to avoid the boot-time IO spike..." } else { "[launcher] 检测到开机自启触发，先等待 {0} 秒错开系统冷启动高峰..." },
        "status_autostart_delay" => if en { "Autostart: DSH will start in {0} s (avoids the boot spike; click Stop to cancel)" } else { "开机自启：等待 {0} 秒后启动 DSH（错开系统冷启动高峰，可点「停止」取消）" },
        "log_autostart_cancelled" => if en { "[launcher] Autostart delay cancelled." } else { "[launcher] 开机自启延迟被取消。" },
        "log_autostart_resume" => if en { "[launcher] Delay finished, launching DSH." } else { "[launcher] 延迟结束，开始启动 DSH。" },
        "err_node_missing" => if en { "Node.js (node.exe) not found.\nDSH requires Node.js: install the LTS from https://nodejs.org, then restart this app and retry." } else { "未找到 Node.js（node.exe）。\nDSH 依赖 Node.js 运行：请先安装 Node.js LTS（https://nodejs.org），装完重启本程序后重试。" },
        // ---------- Node.js 最低版本（DSH 的运行下限，低于它 DSH 起不来） ----------
        // 只有一个 {0} 占位时 fmt 也能正常工作（fmt 是顺序替换，多余的占位不会被用到）
        // 版本过低是**硬拦截**（见 process.rs）：首选项里已不再提供升级/放行入口，
        // 所以文案只指向官方安装包与「重启本程序」——不承诺任何已不存在的界面按钮。
        "err_node_too_old" => if en { "The installed Node.js is too old: detected {0}, but DSH requires {1} or newer.\nDSH will fail to start on this version (cryptic errors or an immediate exit) — it is not a problem with your DSH settings.\nInstall the current LTS from https://nodejs.org (the official installer overwrites the same directory; PATH and your installed DSH are unaffected), then restart this app and retry." } else { "本机 Node.js 版本过低：检测到 {0}，而 DSH 要求 {1} 或更高。\n在这个版本上 DSH 会启动失败（可能报看不懂的错误、或刚起来就退出），这不是 DSH 配置问题。\n请到 https://nodejs.org 安装当前 LTS（官方安装包会覆盖原目录，PATH 与已装的 DSH 都不受影响），装完重启本程序后重试。" },
        "log_node_too_old_block" => if en { "[launcher] Start blocked: Node.js {0} is below the required {1}; DSH cannot boot on it. Upgrade Node.js to the current LTS and restart this app." } else { "[launcher] 已拦截启动：Node.js {0} 低于 DSH 要求的 {1}，DSH 无法在其上启动。请升级 Node.js 到当前 LTS 后重启本程序。" },
        "log_node_version_unknown" => if en { "[launcher] Warning: cannot read the Node.js version string ({0}); skipping the minimum-version check ({1}+ recommended). DSH itself will report any runtime problem." } else { "[launcher] 警告：读不到 Node.js 版本号（{0}），已跳过最低版本检查（建议 {1} 及以上）。若版本确实过低，将由 DSH 自己报运行错误。" },
        "log_node_min_notice_remembered" => if en { "[launcher] Node.js {0} is below {1}; the user chose to keep it (the start check no longer blocks until the next app update)." } else { "[launcher] Node.js {0} 低于 {1}，用户选择保留该版本继续（启动检查已不再拦截，直至下次程序更新）。" },
        "log_node_check_restored" => if en { "[launcher] \"Keep the outdated Node.js\" cleared: a Node.js below the minimum will block the launch again." } else { "[launcher] 已取消「保留过低版本」：Node.js 版本低于下限时将再次拦截启动。" },
        "err_dsh_missing" => if en { "DSH not found: {0}.\nInstall it globally first: npm install -g {1}\n(The first-run wizard can do it in one click; restart this app afterwards.)" } else { "未找到 DSH：{0}。\n请先全局安装：npm install -g {1}\n（首装向导可一键安装，装好后重启本程序。）" },
        "err_dsh_missing_auto" => if en { "DSH not found (auto-detection failed).\nInstall it globally first: npm install -g {0}\n(The first-run wizard can do it in one click; restart this app afterwards.)" } else { "未找到 DSH（自动检测失败）。\n请先全局安装：npm install -g {0}\n（首装向导可一键安装，装好后重启本程序。）" },
        "log_npm_missing_hint" => if en { "[launcher] Note: npm.cmd not found; \"Update DSH / check latest version\" is unavailable (launching still works). Install Node.js to enable it — the first-run wizard can do it in one click." } else { "[launcher] 提示：未找到 npm.cmd，「更新 DSH / 查询最新版本」不可用，但不影响启动。安装 Node.js 后即可用（首装向导可一键安装）。" },
        "err_cwd_invalid" => if en { "Invalid configured path: the process working directory does not exist ({0}, derived from home dir {1}). Check the DSH home dir in Preferences." } else { "配置路径无效：启动进程工作目录不存在（{0}，由家目录 {1} 推导）。请在「首选项」中检查 DSH 家目录。" },
        "err_port_busy" => if en { "Port {0} is occupied by another process (possibly an already-running DSH, or another program). This app will not force-kill unknown processes." } else { "端口 {0} 已被其他进程占用（可能是已在运行的 DSH，也可能是其他程序）。本程序不会强制结束未知进程。" },
        "err_spawn_fail" => if en { "Failed to start DSH: {0} (path: {1}). Check that the path is valid and executable." } else { "启动 DSH 失败: {0}（路径: {1}）。请检查路径是否有效、程序是否有执行权限。" },
        "log_start_cmd" => if en { "[launcher] Command: \"{0}\" {1} --port {2} --no-open{3} (cwd: {4}, DSH_HOME: {5}, PID: {6}; DSH log file: {7})" } else { "[launcher] 启动命令: \"{0}\" {1} --port {2} --no-open{3}（进程工作目录: {4}，DSH_HOME: {5}，PID: {6}；DSH 输出日志: {7}）" },
        // Profile 名来自配置文件（谁都能手改），启动前校验失败时的提示与日志
        "err_profile_bad" => if en { "Unusable profile name: {0}" } else { "Profile 名不可用：{0}" },
        "err_extra_args_profile" => if en { "Remove --profile from extra arguments; the Profile setting decides it" } else { "附加启动参数里不能再写 --profile（Profile 由配置文件里的 profile 字段决定）" },
        // 重启守卫拦下一次重启时留痕：这条是手工验收「后端确实拦了、且没杀进程」的唯一凭据
        "log_restart_blocked" => if en { "[launcher] Restart blocked: {0} task(s) still running; waiting for the user to confirm." } else { "[launcher] 已拦下重启：仍有 {0} 个任务在运行，等待用户确认。" },
        "log_wait_ready" => if en { "[launcher] Waiting for DSH to become ready (default http://127.0.0.1:{0}{1})..." } else { "[launcher] 正在等待 DSH 就绪（默认 http://127.0.0.1:{0}{1}）..." },
        "wait_suffix_timeout" => if en { ", timeout {0} s" } else { "，超时 {0} 秒" },
        "wait_suffix_infinite" => if en { ", no timeout (waits while the DSH process is alive)" } else { "，无超时限制（DSH 进程存活期间持续等待）" },
        "log_detected_url" => if en { "[launcher] Detected DSH's actual listen address: {0} (the page will be loaded from it)" } else { "[launcher] 检测到 DSH 实际监听地址: {0}（将以该地址为准加载页面）" },
        // ---------- S0 端点闸（DshEndpoint / parse_listening_line） ----------
        // 这几条日志的存在意义：端点拿不到时优雅关闭会静默退化成强杀，如果不留痕，
        // 「功能没生效」和「功能报错了没人看见」在用户机器上完全无法区分。
        "log_endpoint_latched" => if en { "[launcher] DSH endpoint latched: {0} (pid {1}); graceful shutdown will use it" } else { "[launcher] 已闩锁 DSH 端点: {0}（pid {1}），优雅关闭将使用它" },
        "log_endpoint_reject" => if en { "[launcher] Ignored a DSH address line: {0}" } else { "[launcher] 忽略一条 DSH 地址行：{0}" },
        "log_endpoint_port_mismatch" => if en { "[launcher] Ignored DSH address line: port {0} does not match configured port {1}" } else { "[launcher] 忽略 DSH 地址行：端口 {0} 与配置端口 {1} 不一致" },
        "log_endpoint_ignored_late" => if en { "[launcher] Ignored a later DSH address line (port {0}); the endpoint latched for this process is port {1} — the first one wins" } else { "[launcher] 忽略后到的 DSH 地址行（端口 {0}）：本代次已闩锁端口 {1}，先到者胜" },
        // ---------- 退出闸（exit_guard.rs） ----------
        // 弹窗标题/说明/按钮只在前端用；Rust 侧用到的是「原生降级框」那三条 + 任务类别。
        "exit_task_kind_update" => if en { "Updating DSH" } else { "更新 DSH" },
        "exit_task_kind_install" => if en { "Setup install" } else { "引导安装" },
        // 不带参数：前端按 `t('exit_task_kind_' + kind)` 拼接，带 {0} 会渲染成字面量
        "exit_task_kind_dsh_session" => if en { "DSH session" } else { "DSH 会话" },
        // 带 cwd 末段的标题由 Rust 生成（前端直接显示 title）
        "exit_task_dsh_session_title" => if en { "Session running: {0}" } else { "会话进行中：{0}" },
        // S2′ 会话探针：真机验收全靠这两条日志
        "log_session_probe_active" => if en { "[launcher] {0} running DSH session(s) detected" } else { "[launcher] 检测到 {0} 个进行中的 DSH 会话" },
        "log_session_probe_unavailable" => if en { "[launcher] Session probe unavailable: {0} (exit is not blocked)" } else { "[launcher] 会话探针不可用：{0}（退出不会因此被拦截）" },
        // §14：记住的页面地址被拒时记一条，把「静默回落裸地址 → 401」变成可诊断
        "log_url_from_config_rejected" => if en { "[launcher] Ignored the remembered DSH page address: {0}" } else { "[launcher] 忽略记住的 DSH 页面地址：{0}" },
        "exit_btn_keep" => if en { "Keep running in background" } else { "继续后台运行" },
        "exit_btn_force" => if en { "Force quit" } else { "强制退出" },
        "exit_fallback_title" => if en { "Quit DSH Desktop?" } else { "确认退出 DSH Desktop" },
        "exit_fallback_body" => if en { "These tasks are still running and will be interrupted:" } else { "以下任务仍在运行，强制退出会中断它们：" },
        "exit_fallback_none" => if en { "The UI is unresponsive, so the task list cannot be shown. Force quit anyway?" } else { "界面无响应，无法显示任务列表。仍要强制退出吗？" },
        "log_exit_kind" => if en { "[launcher] Exit flow started (kind: {0})" } else { "[launcher] 退出流程开始（类型 {0}）" },
        // 案发记录写不进去只记日志、不阻断退出：退出流程优先于报告
        "log_exit_state_fail" => if en { "[launcher] Failed to write the exit record (exit-state.json): {0}. The exit itself continues." } else { "[launcher] 写入退出记录（exit-state.json）失败：{0}。退出流程照常继续。" },
        // ---------- S3 优雅关闭 ----------
        "log_graceful_skip" => if en { "[launcher] Graceful shutdown skipped: {0}" } else { "[launcher] 跳过优雅关闭：{0}" },
        "log_graceful_failed" => if en { "[launcher] Graceful shutdown ineffective (HTTP {0}); terminating the process tree" } else { "[launcher] 优雅关闭未生效（HTTP {0}），改为结束进程树" },
        "log_exit_before_ready" => if en { "[launcher] The DSH process exited before the service was ready (exit code {0}) — start failed! Open the log to see DSH's raw output." } else { "[launcher] DSH 进程在服务就绪前已退出（退出码 {0}），启动失败！请打开日志查看 DSH 的原始输出。" },
        "err_exit_before_ready" => if en { "DSH failed to start: the process exited before the port was ready (exit code {0})" } else { "DSH 启动失败：进程在端口就绪前退出（退出码 {0}）" },
        "log_proc_check_fail" => if en { "[launcher] Failed to check the DSH process state: {0}" } else { "[launcher] 检查 DSH 进程状态失败: {0}" },
        "log_ready_embed" => if en { "[launcher] DSH is ready (waited {0} s), embedding page {1}..." } else { "[launcher] DSH 服务已就绪（共等待 {0} 秒），正在内嵌页面 {1} …" },
        "log_timeout_stop" => if en { "[launcher] Timed out waiting for DSH ({0} s); stopping the process tree. If DSH cold start really needs longer, raise the timeout in Preferences or set it to 0 (wait forever)." } else { "[launcher] 等待 DSH 就绪超时（{0} 秒），正在停止进程树。若 DSH 冷启动确实很慢，可在首选项中调大超时或设为 0（一直等待）。" },
        "err_timeout" => if en { "Start timeout: DSH was not ready within {0} s; the process has been stopped. Raise the timeout in Preferences, or set 0 to wait forever." } else { "启动超时：DSH 在 {0} 秒内未就绪，进程已停止。可在首选项中调大超时时间，或设为 0 表示一直等待。" },
        "log_stopping_tree" => if en { "[launcher] Terminating the DSH process tree: taskkill /PID {0} /T /F ..." } else { "[launcher] 正在结束 DSH 进程树: taskkill /PID {0} /T /F ..." },
        "log_taskkill_out" => if en { "[launcher] taskkill: {0}" } else { "[launcher] taskkill: {0}" },
        "log_taskkill_fail" => if en { "[launcher] taskkill failed: {0} (the Job Object will clean up when this app exits)" } else { "[launcher] taskkill 执行失败: {0}（Job Object 会在程序退出时兜底清理）" },
        "log_stopped" => if en { "[launcher] DSH stopped." } else { "[launcher] DSH 已停止。" },
        "log_connect_existing" => if en { "[launcher] Connected to the existing service on port {0}. Note: this service was not started by this app; quitting the app will not stop it." } else { "[launcher] 连接到端口 {0} 上的现有服务。注意：该服务不是本程序启动的，关闭本程序不会停止它。" },
        "err_connect_no_listener" => if en { "No service is listening on port {0}; cannot connect." } else { "端口 {0} 当前没有服务在监听，无法连接。" },
        "log_disconnected_external" => if en { "[launcher] Disconnected from the external service (it was not started by this app and keeps running)." } else { "[launcher] 已断开与外部服务的连接（该服务不是本程序启动的，仍在运行）。" },
        "err_restart_not_running" => if en { "DSH is not running; cannot restart" } else { "DSH 当前未在运行，无法重启" },

        // ---------- 内嵌页面 / 刷新 ----------
        "log_no_main_window" => if en { "[launcher] Main window not found; cannot embed the DSH page." } else { "[launcher] 找不到主窗口，无法内嵌 DSH 页面。" },
        // 内嵌页显隐失败：这是「弹窗被原生页盖住、看起来点了没反应」唯一能留下的证据，
        // 所以不能像原来那样把 show/hide 的错误 `let _ =` 吞掉。
        "log_webview_toggle_fail" => if en { "[launcher] Failed to {0} the embedded DSH page: {1} — a dialog opened at that moment may be covered by it." } else { "[launcher] 未能{0}内嵌的 DSH 页面：{1} —— 此刻打开的弹窗可能被它盖住。" },
        "log_embed_fail" => if en { "[launcher] Failed to embed the DSH page: {0}" } else { "[launcher] 内嵌 DSH 页面失败: {0}" },
        "log_load_fail" => if en { "[launcher] Failed to navigate the embedded DSH page: {0}" } else { "[launcher] 内嵌 DSH 页面跳转失败: {0}" },
        "log_invalid_url" => if en { "[launcher] Invalid load URL: {0}" } else { "[launcher] 非法的加载地址: {0}" },
        "err_not_running_refresh" => if en { "DSH service is not running." } else { "DSH 服务未在运行。" },
        "log_refreshed_page" => if en { "[launcher] Refreshed the DSH page (service not restarted)." } else { "[launcher] 已刷新 DSH 页面（DSH 服务未重启）。" },
        "log_reopened_page" => if en { "[launcher] Re-opened the DSH page (service not restarted)." } else { "[launcher] 已重新打开 DSH 页面（DSH 服务未重启）。" },
        "log_using_last_url" => if en { "[launcher] Using the last recorded DSH page address (includes the session token if the service requires one)." } else { "[launcher] 复用上次记录的 DSH 页面地址（若服务需要会话令牌，已一并带上）。" },

        // ---------- 配置 / 通用命令错误 ----------
        "err_cfg_dir" => if en { "Cannot create config dir {0}: {1}" } else { "无法创建配置目录 {0}: {1}" },
        "err_cfg_write" => if en { "Cannot write config file {0}: {1}" } else { "无法写入配置文件 {0}: {1}" },
        "err_port_invalid" => if en { "Invalid port: must be a number from 1 to 65535" } else { "端口无效：必须是 1 到 65535 之间的数字" },
        "err_home_empty" => if en { "The DSH home directory must not be empty" } else { "DSH 家目录不能为空" },
        "err_paths_empty" => if en { "Paths must not be empty (click \"Auto-detect\" to fill them)" } else { "路径不能为空（可点击「自动检测」填写）" },
        "log_config_saved" => if en { "[launcher] Configuration saved to {0} (port / args take effect on the next DSH start)" } else { "[launcher] 配置已保存到 {0}（端口 / 参数将在下次启动 DSH 时生效）" },
        "log_locale_synced" => if en { "[launcher] DSH UI language synced (locale.preference={0} → the profile's cordis.patch.yml; the legacy settings.yaml is written too). DSH's own UI updates after DSH restarts." } else { "[launcher] 已同步 DSH 界面语言（locale.preference={0} → profile 的 cordis.patch.yml；旧版 settings.yaml 一并写出），DSH 界面将在其下次启动/重启后变化。" },
        "err_locale_sync_fail" => if en { "[launcher] Warning: failed to write the locale into DSH's config (cordis.patch.yml / settings.yaml): {0}" } else { "[launcher] 警告：写入 DSH 的语言配置（cordis.patch.yml / settings.yaml）失败：{0}" },
        "log_theme_synced" => if en { "[launcher] Appearance synced (ui-theme.preference={0} → the profile's cordis.patch.yml; the legacy settings.yaml is written too). Older DSH followed it live; DSH 0.2.x applies it at its next start." } else { "[launcher] 外观已同步写入 DSH 的配置（ui-theme.preference={0} → profile 的 cordis.patch.yml；旧版 settings.yaml 一并写出）。旧版 DSH 实时跟随换肤；新版 DSH 在其下次启动/重启后生效。" },
        "err_theme_sync_fail" => if en { "[launcher] Warning: failed to write the appearance into DSH's config (cordis.patch.yml / settings.yaml): {0}" } else { "[launcher] 警告：写入 DSH 的外观配置（cordis.patch.yml / settings.yaml）失败：{0}" },
        "log_appearance_changed" => if en { "[launcher] Appearance switched to \"{0}\" (Desktop chrome and the DSH page both follow)." } else { "[launcher] 外观已切换为「{0}」，桌面端与 DSH 页面同步生效。" },
        "log_lang_changed" => if en { "[launcher] Interface language switched to {0}. Tray/menu texts update immediately; a restart is never required." } else { "[launcher] 界面语言已切换为「{0}」。托盘菜单等文字已同步更新；无需重启即可生效（重启后同样生效）。" },
        // 工具栏模式（固定显示 / 自动隐藏；自动隐藏只对日常模式生效，安全模式恒为固定）
        "log_toolbar_mode_changed" => if en { "[launcher] Toolbar mode switched to {0} (pinned = always visible; auto = slides down when the cursor reaches the top edge). Safe Mode always stays pinned." } else { "[launcher] 工具栏模式已切换为 {0}（pinned = 固定显示；auto = 自动隐藏，鼠标移到窗口顶部时滑出）。安全模式下恒为固定显示。" },
        // 内容区几何诊断：排查「内嵌页面底部被切掉 / 被摆到窗口左上角」这类问题
        // （高度给成整窗高时，子窗口底边越过父客户区，被裁掉的正是底部可见内容）
        "log_toolbar_geometry" => if en { "[launcher] Content geometry: window client height {0}px, scale {1}x, top offset {2}px, embedded page {3}x{4}px, client rect {5}px" } else { "[launcher] 内容区几何：窗口内高 {0}px · 缩放 {1}x · 顶部偏移 {2}px · 内嵌页面 {3}x{4}px · 客户区 {5}px" },
        // 内嵌入口探针：用来区分「根本没走到内嵌这段代码」和「走到了但几何守卫静默返回」。
        // 值只有两个 ASCII 标记，便于 grep：create-child / refresh-existing。
        // 之所以值得单独一条：真实出现过「7 次内嵌、0 条几何日志」，当时无法判断
        // 是代码没跑还是日志被守卫吞掉 —— 有这一条，两种情形在日志里立刻可分辨。
        "log_embed_enter" => if en { "[launcher] Embed entry: {0}" } else { "[launcher] 内嵌入口：{0}" },
        "err_cmd_timeout" => if en { "Command timed out after {0} s" } else { "命令执行超时（{0} 秒）" },
        "err_cmd_spawn" => if en { "Cannot start {0}: {1}" } else { "无法启动 {0}: {1}" },
        "err_cmd_wait" => if en { "Failed to wait for the command to exit: {0}" } else { "等待命令退出失败: {0}" },
        "err_logdir_create" => if en { "Cannot create the log directory {0}: {1}" } else { "无法创建日志目录 {0}: {1}" },
        "err_logdir_open" => if en { "Cannot open the log directory: {0}" } else { "无法打开日志目录: {0}" },
        "err_bad_url" => if en { "Invalid URL: {0}" } else { "非法链接: {0}" },
        "err_browser_open" => if en { "Cannot open the browser: {0}" } else { "无法打开浏览器: {0}" },
        // 配置项里的 cmd 元字符（见 process.rs 的 command_for / validate_arg_token）
        "err_cfg_arg_danger" => if en { "Unsafe {0} value \"{1}\": the character \"{2}\" is not allowed. This field is passed to the npm / DSH command line, so shell metacharacters (& | < > ^ % ! and quotes) are rejected; ordinary flags such as --host=127.0.0.1 or --no-open are unaffected." } else { "{0} 的值「{1}」不安全：含有不允许的字符「{2}」。该字段会作为参数交给 npm / DSH 的命令行，因此拒绝 shell 元字符（& | < > ^ % ! 及引号）；普通参数如 --host=127.0.0.1、--no-open 不受影响。" },
        "err_cfg_prog_danger" => if en { "Unsafe program path \"{0}\": the character \"{1}\" is not allowed (cmd.exe could expand it or break the quoting). Please pick this file again in Preferences." } else { "程序路径「{0}」不安全：含有不允许的字符「{1}」（可能被 cmd.exe 展开或破坏引号配对）。请在「首选项」中重新选择该程序。" },
        // ---------- 配置路径策略（MEDIUM-3，见 config.rs 的 validate_home_dir / validate_program_file） ----------
        "err_path_empty" => if en { "{0}: the path is empty. Fill it in or click \"Auto-detect\" in Preferences." } else { "{0}：路径为空。请在「首选项」中填写，或点击「自动检测」。" },
        "err_path_relative" => if en { "{0}: must be an absolute path (e.g. C:\\Users\\you\\.dsh); relative paths are rejected." } else { "{0}：必须是绝对路径（例如 C:\\Users\\你\\.dsh），不接受相对路径。" },
        "err_path_unc" => if en { "{0}: network share paths (\\\\server\\share) are rejected — writing there leaks credentials via NTLM, and running a program from there hands the binary to whatever answers that share." } else { "{0}：不接受网络共享路径（\\\\服务器\\共享）。往共享写会触发 NTLM 认证而外泄凭据，从共享执行程序等于把可执行文件交给对端服务器。" },
        "err_path_traversal" => if en { "{0}: the path contains \"..\" parent-directory segments and was rejected. Please pick the folder directly." } else { "{0}：路径中包含「..」上级跳转，已拒绝。请直接选择目标文件夹。" },
        "err_path_root" => if en { "{0}: cannot be a drive root, the user profile folder itself, or one of its parents — otherwise the DSH process working directory would land somewhere that can see every user's files." } else { "{0}：不能是驱动器根目录、用户目录本身或其上层目录——否则 DSH 进程的工作目录会落在能看见所有用户文件的位置。" },
        "err_path_system" => if en { "{0}: cannot be inside a system or program directory (Windows / Program Files / ProgramData)." } else { "{0}：不能位于系统或程序目录内（Windows / Program Files / ProgramData）。" },
        "err_path_temp" => if en { "{0}: this program lives in a temp directory, which is rejected (trivial to hijack or pre-plant). Please install Node.js / DSH to a permanent location." } else { "{0}：该程序位于临时目录，已拒绝（临时目录极易被劫持或抢先植入）。请把 Node.js / DSH 安装到固定位置。" },
        "err_prog_ext" => if en { "{0}: only .exe / .cmd / .bat can be launched (a .ps1 or extension-less file would go through unpredictable file associations). Re-select the program in Preferences." } else { "{0}：只允许启动 .exe / .cmd / .bat 文件（.ps1 或无扩展名会走不可预测的文件关联）。请在「首选项」中重新选择。" },
        "err_prog_missing" => if en { "{0}: no such executable file. Click \"Auto-detect\" in Preferences or pick the path again." } else { "{0}：找不到该可执行文件。请在「首选项」中点「自动检测」或重新选择路径。" },

        // ---------- 自选背景音乐（startup_music_path / 读取失败） ----------
        "err_music_ext" => if en { "{0}: unsupported music format. Pick .mp3 / .wav / .m4a / .ogg / .flac — the app's webview cannot decode .wma / .mka / .ape etc., and such a file would save fine but play nothing." } else { "{0}：不支持的音乐格式。请选择 .mp3 / .wav / .m4a / .ogg / .flac —— 程序的 webview 无法解码 .wma / .mka / .ape 等格式，那类文件能保存成功却不会出声。" },
        "err_music_missing" => if en { "{0}: no such music file. Re-pick it in Preferences, or clear the field to go back to the built-in tune." } else { "{0}：找不到该音乐文件。请在「首选项」中重新选择，或清空该栏改回内置曲目。" },
        "err_music_too_big" => if en { "{0}: larger than 32 MB. Please pick a shorter track or a more compressed file." } else { "{0}：文件超过 32 MB。请选择更短的曲目，或压缩率更高的文件。" },
        "err_music_read" => if en { "Cannot read the music file {0}: {1}" } else { "无法读取音乐文件 {0}：{1}" },
        "pick_filter_music" => if en { "Music files" } else { "音乐文件" },

        // ---------- 版本 / 包检测 ----------
        "err_ver_flags" => if en { "Cannot read the local DSH version (--version / -v / -V all failed)" } else { "无法获取本地 DSH 版本（--version / -v / -V 均不可用）" },
        "err_ver_no_dsh" => if en { "dsh.cmd not found ({0}); cannot read the local version" } else { "找不到 dsh.cmd（{0}），无法获取本地版本" },
        "err_ver_parse" => if en { "Cannot parse the \"npm view {0} dist-tags\" output:\n{1}" } else { "无法解析 \"npm view {0} dist-tags\" 的输出：\n{1}" },
        "err_view_fail" => if en { "npm view failed: {0}" } else { "npm view 失败: {0}" },
        "err_no_npm_view" => if en { "npm.cmd not found ({0}); cannot query the latest version" } else { "找不到 npm.cmd（{0}），无法查询最新版本" },
        "err_no_npm_detect" => if en { "Cannot start npm: {0}. npm is auto-detected now — install Node.js first (the first-run wizard can do it in one click), then restart this app." } else { "无法启动 npm: {0}。npm 现在由环境自动检测：请先安装 Node.js（首装向导可一键安装），装好后重启本程序" },
        "log_pkg_none" => if en { "No dsh-related package found among the global npm packages.\n\nFull output:\n{0}" } else { "未在 npm 全局包中发现 dsh 相关包。\n\n完整输出:\n{0}" },
        "log_pkg_found" => if en { "Detected global packages:\n{0}\n\nFull output:\n{1}" } else { "检测到全局包:\n{0}\n\n完整输出:\n{1}" },
        "err_pkg_list_fail" => if en { "npm list failed:\n{0}" } else { "npm list 执行失败:\n{0}" },

        // ---------- 更新 DSH ----------
        "err_update_busy" => if en { "An update task is already running; please wait" } else { "已有更新任务正在进行，请等待完成" },
        // 版本频道只允许 latest / next（白名单见 update_dsh）：走到这里说明调用方被改坏了
        "err_update_bad_tag" => if en { "Refusing to run the update: the version channel must be either \"latest\" or \"next\"." } else { "已拒绝执行更新：版本频道只能是 latest 或 next。" },
        "log_update_backup_remind" => if en { "[update] Reminder: whether you upgrade or roll back, back up the DSH home directory {0} first — settings, credentials and session data live there and another version may rewrite their format." } else { "[update] 提醒：无论升级还是退回旧版本，请先备份 DSH 家目录 {0}（配置、密钥与会话数据都在这里，另一个版本可能改写其格式）。" },
        "err_no_npm_update" => if en { "Cannot start npm: {0}. npm is auto-detected now — install Node.js first (the first-run wizard can do it in one click), then restart this app." } else { "找不到 npm: {0}。npm 现在由环境自动检测：请先安装 Node.js（首装向导可一键安装），装好后重启本程序" },
        "log_update_cmd" => if en { "[update] Running: \"{0}\" {1} (process cwd: {2} — unrelated to DSH workspaces, PID: {3})" } else { "[update] 执行: \"{0}\" {1}（进程工作目录: {2}，PID: {3}；DSH 工作区与此目录无关）" },
        "err_npm_spawn" => if en { "npm failed to start: {0}" } else { "npm 启动失败: {0}" },
        "err_npm_wait" => if en { "Failed to wait for npm to exit: {0}" } else { "等待 npm 退出失败: {0}" },
        "pick_filter_exec" => if en { "Command scripts / executables" } else { "命令脚本 / 可执行文件" },
        "log_update_ok" => if en { "[update] npm update succeeded (exit code 0)." } else { "[update] npm 更新成功（退出码 0）。" },
        "msg_update_success" => if en { "Update succeeded" } else { "更新成功" },
        "log_update_fail_code" => if en { "[update] npm update failed (exit code {0}); DSH will not be restarted. Check the log." } else { "[update] npm 更新失败（退出码 {0}），不会自动启动 DSH。请查看日志。" },
        "msg_update_fail_code" => if en { "Update failed (exit code {0}); see the log" } else { "更新失败（退出码 {0}），详见日志" },
        // 更新进行中的实时进度（页面进度区每秒刷新一次）
        "update_npm_progress" => if en { "Downloading and installing the new DSH via npm… {0} package file(s) fetched ({1} s elapsed)" } else { "正在通过 npm 下载并安装新版 DSH… 已获取 {0} 个包文件（用时 {1} 秒）" },

        // ---------- 更新失败：把 npm 错误码翻成人话 ----------
        // 这些文案由 process::npm_failure_hint 在**失败那一刻**按 npm 输出尾部匹配后取用。
        // 每一条都要回答「用户现在该做什么」，而不只是复述错误。
        "upd_err_idle_timeout" => if en {
            "The download stalled: some packages took over 2 minutes each and npm gave up waiting for the connection to go idle. This is usually a slow or unstable network, not a broken install. Try a faster npm registry below, or retry later."
        } else {
            "下载卡住了：部分包单个就花了两分多钟，npm 判定连接长时间没有数据而放弃。通常是网络慢或不稳定，而不是安装本身坏了。可以在下面换一个更快的 npm 源，或稍后重试。"
        },
        "upd_err_timeout" => if en {
            "Timed out talking to the npm registry. Check your network / proxy, then retry."
        } else {
            "连接 npm 源超时。请检查网络或代理设置后重试。"
        },
        "upd_err_nospace" => if en {
            "Not enough disk space (ENOSPC). Free some space on the drive holding the npm cache, then retry."
        } else {
            "磁盘空间不足（ENOSPC）。请清理 npm 缓存所在磁盘的空间后重试。"
        },
        "upd_err_busy" => if en {
            "Some files were in use (EPERM / EBUSY) — usually DSH or an antivirus still holding them. Fully quit DSH (and pause the antivirus scan if needed), then retry."
        } else {
            "有文件被占用（EPERM / EBUSY），通常是 DSH 没完全退出，或杀毒软件正在扫描。请完全退出 DSH（必要时暂停杀毒扫描）后重试。"
        },
        "upd_err_denied" => if en {
            "Permission denied (EACCES). The npm global directory needs write access — try running as administrator."
        } else {
            "权限不足（EACCES）。npm 全局目录需要写权限 —— 可尝试以管理员身份运行。"
        },
        "upd_err_network" => if en {
            "Could not reach the npm registry (DNS / connection / certificate error). Check your network and proxy settings, then retry."
        } else {
            "连不上 npm 源（DNS / 连接 / 证书错误）。请检查网络与代理设置后重试。"
        },

        // ---------- 开机自启 ----------
        "log_autostart_on" => if en { "[launcher] Start-with-Windows enabled." } else { "[launcher] 已开启开机自动启动。" },
        "log_autostart_off" => if en { "[launcher] Start-with-Windows disabled." } else { "[launcher] 已关闭开机自动启动。" },
        "err_autostart_enable" => if en { "Failed to enable autostart: {0}" } else { "启用开机自启失败：{0}" },
        "err_autostart_disable" => if en { "Failed to disable autostart: {0}" } else { "取消开机自启失败：{0}" },
        "log_tray_autostart_fail" => if en { "[launcher] Failed to toggle autostart: {0}" } else { "[launcher] 切换开机自启失败：{0}" },
        "log_tray_autostart_state" => if en { "[launcher] Autostart {0}." } else { "[launcher] 开机自启已{0}。" },
        "word_on" => if en { "enabled" } else { "开启" },
        "word_off" => if en { "disabled" } else { "关闭" },

        // ---------- 托盘菜单 ----------
        "tray_show" => if en { "Show Main Window" } else { "显示主窗口" },
        "tray_autostart" => if en { "Start with Windows" } else { "开机自动启动" },
        "tray_quit" => if en { "Exit" } else { "退出" },
        // 「启动 / 停止 DSH」从工具栏搬到托盘（用户要求 2026-10-21）：
        // 日常用不到（程序启动时自动拉起），但卡在 error 状态时「停止」是逃生口。
        "tray_start_dsh" => if en { "Start DSH" } else { "启动 DSH" },
        "tray_stop_dsh" => if en { "Stop DSH" } else { "停止 DSH" },
        // ---------- Profile 子菜单（托盘） ----------
        "tray_profile" => if en { "Profile" } else { "Profile" },
        "tray_profile_no_web" => if en { " (no web UI)" } else { "（无 Web 界面）" },
        "tray_profile_open_dir" => if en { "Open profiles folder" } else { "打开 Profile 目录" },
        // 托盘菜单在 Rust 侧构造（build_tray_menu），所以这条必须在 i18n.rs，
        // 只放前端词典会让菜单项显示成未知 key 标记。
        "tray_profile_new" => if en { "New profile…" } else { "新建 Profile…" },
        "err_profile_missing" => if en { "Profile \"{0}\" does not exist ({1} not found)" } else { "Profile「{0}」不存在（找不到 {1}）" },
        "err_profile_not_web" => if en { "Profile \"{0}\" has no web UI and cannot be used as the everyday profile" } else { "Profile「{0}」没有 Web 界面，不能作为日常 Profile 启动" },
        "err_profile_switch_busy" => if en { "DSH is \"{0}\" right now; wait until it settles before switching profile" } else { "DSH 当前状态为「{0}」，请等它稳定后再切换 Profile" },
        "profile_switch_confirm_title" => if en { "Switch profile" } else { "切换 Profile" },
        "profile_switch_confirm_body" => if en { "Switching to \"{0}\" restarts DSH and interrupts the tasks below:" } else { "切换到「{0}」会重启 DSH，以下任务会被中断：" },
        "profile_switch_btn_go" => if en { "Switch anyway" } else { "仍要切换" },
        "profile_switch_btn_cancel" => if en { "Cancel" } else { "取消" },
        "log_profile_switched" => if en { "[launcher] Profile switched: {0} → {1}" } else { "[launcher] Profile 已切换：{0} → {1}" },
        "log_profile_switch_noop" => if en { "[launcher] Profile is already \"{0}\"; nothing to switch" } else { "[launcher] Profile 已经是「{0}」，无需切换" },
        "log_profile_switch_cancelled" => if en { "[launcher] Profile switch cancelled by the user (config and process untouched)" } else { "[launcher] 用户取消了 Profile 切换（配置与进程均未改动）" },
        "log_profile_switch_deferred" => if en { "[launcher] Profile recorded as \"{0}\"; DSH is not running, so it applies at the next start" } else { "[launcher] Profile 已记为「{0}」，DSH 当前未在运行，下次启动生效" },
        // ---------- Profile 新建与归档（P4） ----------
        "err_profile_exists" => if en { "Profile \"{0}\" already exists" } else { "Profile「{0}」已存在" },
        "err_profile_no_dsh" => if en { "Cannot find the dsh command; cannot create a profile" } else { "找不到 dsh 命令，无法新建 Profile" },
        "err_profile_create_fail" => if en { "Failed to create the profile: {0}" } else { "新建 Profile 失败：{0}" },
        "err_profile_new_uppercase" => if en { "Profile names must be lowercase (Windows filenames are case-insensitive)" } else { "Profile 名只能用小写（Windows 文件名不分大小写）" },
        "err_profile_new_shipped" => if en { "\"{0}\" is a built-in template name and cannot be a custom profile" } else { "「{0}」是内置模板名，不能作为新建目标" },
        "err_profile_new_reserved" => if en { "\"{0}\" is reserved for backup/rescue use" } else { "「{0}」是灾备/救援等用途的保留名" },
        "err_profile_archive_active" => if en { "\"{0}\" is the active profile; switch away before archiving it" } else { "「{0}」是当前 Profile，不能归档；先切到别的 Profile" },
        "err_profile_archive_shipped" => if en { "\"{0}\" is a built-in template and cannot be archived" } else { "「{0}」是内置模板，不能归档" },
        "err_profile_archive_fail" => if en { "Failed to archive: {0}" } else { "归档失败：{0}" },
        "log_profile_created" => if en { "[launcher] Profile created: {0}" } else { "[launcher] Profile 已新建：{0}" },
        "log_profile_archived" => if en { "[launcher] Profile archived: {0} → {1}" } else { "[launcher] Profile 已归档：{0} → {1}" },
        // ---------- 桌面能力（P5：新建时预装 / 设置页补装） ----------
        "cap_py_no_python" => if en { "Python not found" } else { "未检测到 Python" },
        "cap_py_not_released" => if en { "Python office kit is not installed" } else { "未安装 Python 办公包" },
        "cap_office_not_installed" => if en { "OnlyOffice is not installed" } else { "未安装 OnlyOffice" },
        "cap_office_not_released" => if en { "Office bridge is not installed" } else { "未安装 Office 桥接" },
        "cap_mst_not_released" => if en { "Memory, skills & tools are not installed" } else { "未安装记忆，技能与工具" },
        "err_capability_unknown" => if en { "Unknown capability: {0}" } else { "未知的预装能力：{0}" },
        "err_caps_active_tasks" => if en { "{0} task(s) are running; wait for them before installing" } else { "当前有 {0} 个任务在运行，先等它们结束再装" },
        // 三条「已装但当前 profile 没有」的诚实文案（P5 去掉 released 进门条件后必需）
        "py_bridge_not_in_profile" => if en { "Installed, but not registered in this profile; pick it under \"Pre-installed capabilities\" when creating one, or use \"Add capabilities…\" in Settings" } else { "已安装，但当前 Profile 没有注册；新建 Profile 时可在「预装能力」里勾选，或到设置页点「装能力…」补装" },
        "office_bridge_not_in_profile" => if en { "Installed, but not registered in this profile; pick it under \"Pre-installed capabilities\" when creating one, or use \"Add capabilities…\" in Settings" } else { "已安装，但当前 Profile 没有注册；新建 Profile 时可在「预装能力」里勾选，或到设置页点「装能力…」补装" },
        "mst_msg_not_in_profile" => if en { "Installed, but not registered in this profile; pick it under \"Pre-installed capabilities\" when creating one, or use \"Add capabilities…\" in Settings" } else { "已安装，但当前 Profile 没有注册；新建 Profile 时可在「预装能力」里勾选，或到设置页点「装能力…」补装" },

        // ---------- 首次运行引导：Node.js ----------
        "err_setup_busy" => if en { "A guided setup task is already running" } else { "已有引导安装任务正在进行" },
        // ---------- 引导安装的下载完整性校验（SHA-256） ----------
        "setup_tempdir_fail" => if en { "Cannot create the private temp directory for the download ({0}); installation aborted." } else { "无法为下载创建私有临时目录（{0}），已中止安装。" },
        "setup_verify_bad_version" => if en { "Refusing to verify/install: the resolved Node.js version \"{0}\" is not a plain numeric version string." } else { "拒绝校验/安装：解析出的 Node.js 版本号「{0}」不是合法的纯数字版本串。" },
        "setup_verify_dl_fail" => if en { "Cannot download the official SHASUMS256.txt checksum list ({0}). Refusing to install an unverified package — check your network and retry, or install manually from {1}." } else { "无法下载官方校验清单 SHASUMS256.txt（{0}）。为避免安装未经验证的文件，已中止——请检查网络后重试，或到 {1} 手动下载安装。" },
        "setup_verify_no_entry" => if en { "The official SHASUMS256.txt has no entry for {0}; cannot verify the download, so installation aborted. Retry later or install manually from {1}." } else { "官方校验清单中没有 {0} 这一条目，无法验证下载文件，已中止安装。可稍后重试，或到 {1} 手动下载安装。" },
        "setup_verify_bad_digest" => if en { "The official digest entry for {0} is malformed (expected 64 hex characters); installation aborted for safety. If this persists, download manually from {1}." } else { "官方清单中 {0} 的校验值格式异常（应为 64 位十六进制字符），出于安全已中止安装。若持续如此，请从 {1} 手动下载。" },
        "setup_dl_too_large" => if en { "The downloaded file is implausibly large ({0} bytes, limit {1}); installation aborted." } else { "下载文件体积异常偏大（{0} 字节，上限 {1}），已中止安装。" },
        "setup_hash_mismatch" => if en { "SHA-256 mismatch for {0}! Official list: {1} Downloaded: {2} The file was deleted and installation aborted — the download may have been tampered with (proxy/network interference). You can retry, or install manually from https://nodejs.org." } else { "{0} 的 SHA-256 与官方清单不一致！官方记录：{1} 实际下载：{2} 已删除该文件并中止安装——下载可能被篡改（代理/网络劫持）。可稍后重试，或到 https://nodejs.org 手动安装。" },
        "setup_hash_ok" => if en { "v{0} installer verified (SHA-256 {1})" } else { "v{0} 安装包校验通过（SHA-256 {1}）" },
        "setup_dl_start" => if en { "Downloading the official Node.js v{0} LTS installer: {1}" } else { "开始下载官方 Node.js v{0} LTS 安装包：{1}" },
        "setup_lts_resolved" => if en { "[launcher] Resolved the newest LTS on the v{0} line: v{1}" } else { "[launcher] 已解析 v{0} 线当前最新 LTS：v{1}" },
        "setup_lts_fallback" => if en { "[launcher] Cannot resolve the newest LTS ({0}); using the pinned v{1} instead." } else { "[launcher] 未能解析最新 LTS（{0}），改用固定版本 v{1}。" },
        "setup_node_no_msi_entry" => if en { "no -x64.msi entry found in the official SHASUMS256.txt" } else { "官方 SHASUMS256.txt 中未找到 -x64.msi 条目" },
        "setup_path_refreshed" => if en { "[launcher] Node.js has updated the system PATH; this app refreshed its own PATH ({0} new dir(s)) so npm installs can find node." } else { "[launcher] Node.js 已写入系统 PATH，本进程 PATH 同步刷新（新增 {0} 个目录），后续 npm 安装可以找到 node。" },
        // 进度行由两个下载来源共用（Node / Python），所以**不点名是哪个安装包** ——
        // 谁在下载由前一行的「开始下载 …」说清楚，这里只报百分比与体积。
        "setup_dl_progress" => if en { "Downloading the installer… {0}% ({1} / {2} MB)" } else { "正在下载安装包… {0}%（{1} / {2} MB）" },
        "setup_dl_progress_unknown" => if en { "Downloading the installer… {0} MB so far" } else { "正在下载安装包… 已下载 {0} MB" },
        "setup_npm_progress" => if en { "Downloading and installing DSH via npm… {0} package file(s) fetched ({1} s)" } else { "正在通过 npm 下载并安装 DSH… 已获取 {0} 个包文件（用时 {1} 秒）" },
        "err_lang_persist_fail" => if en { "[launcher] Failed to persist the language choice: {0}" } else { "[launcher] 语言选择保存失败: {0}" },
        "setup_curl_fallback" => if en { "curl download unavailable ({0}); falling back to PowerShell..." } else { "curl 下载不可用（{0}），改用 PowerShell…" },
        "setup_no_dl_tool" => if en { "No usable download tool found" } else { "未找到可用的下载工具" },
        // 只在「拿到未解压的 gzip 字节」时出现（见 process.rs::decode_download_bytes）：
        // 必须与「网络坏了」区分开 —— 内容其实完整，只是没解开，别让人白查半天网络。
        // 措辞不猜是谁没解压：实践中可能是响应没声明压缩，也可能是声明了而本次下载工具
        // （旧版 curl / PowerShell 落盘）没解 —— 两种都符合「拿到了、但没解开」。
        "setup_gzip_undecoded" => if en { "the downloaded content is gzip-compressed but was not decompressed, so it cannot be read" } else { "拿到的是未解压的 gzip 内容，无法读取（服务器返回了压缩数据，但本次下载没能解开）" },
        "setup_dl_bad_url" => if en { "Refusing to download from an unexpected address: {0} (only https://nodejs.org/dist/ and https://www.python.org/ are allowed)." } else { "拒绝从非预期地址下载：{0}（只允许 https://nodejs.org/dist/ 与 https://www.python.org/）。" },
        "setup_no_curl" => if en { "curl.exe not found" } else { "未找到 curl.exe" },
        "setup_curl_fail" => if en { "curl failed: {0}" } else { "curl 执行失败: {0}" },
        "setup_net_denied" => if en { "Cannot reach the network or access was denied" } else { "无法连接网络或访问被拒绝" },
        "setup_ps_fail" => if en { "PowerShell download failed" } else { "PowerShell 下载失败" },
        "setup_ps_dl_fail" => if en { "{0}: {1}. Check your network and retry, or download it manually from {2}." } else { "{0}：{1}。请检查网络连接后重试，或到 {2} 手动下载安装。" },
        "setup_dl_timeout" => if en { "Download timed out or failed ({0}). Check your network, or download the installer manually from {1}." } else { "下载超时或失败（{0}）。请检查网络连接，或到 {1} 手动下载安装。" },
        "setup_dl_incomplete" => if en { "Download failed: the file is incomplete ({0} bytes). Check your network and retry, or download manually from {1}." } else { "下载失败：文件不完整（{0} 字节）。请检查网络后重试，或到 {1} 手动下载安装。" },
        "setup_dl_missing" => if en { "Download failed: the file was not saved to {0}. Check your network connection and retry, or download manually from {1}." } else { "下载失败：文件未能保存到 {0}。请检查网络连接后重试，或到 {1} 手动下载安装。" },
        "setup_install_launch" => if en { "Download finished. Launching the official installer — please confirm the UAC prompt and wait until it completes..." } else { "下载完成，正在启动官方安装程序。请在弹出的安装窗口 / UAC 提示中确认并等待完成……" },
        "setup_msi_launch_fail" => if en { "Cannot launch the installer (msiexec): {0}. Install Node.js manually from {1}, then click \"Re-check\"." } else { "无法启动安装程序（msiexec）: {0}。可到 {1} 手动下载安装 Node.js 后点击「重新检测」。" },
        "setup_install_timeout" => if en { "Timed out waiting for the installer (30 minutes); giving up. Install manually from https://nodejs.org, then click \"Re-check\" here." } else { "等待安装程序完成超时（30 分钟），已中止等待。可到 https://nodejs.org 手动安装，然后回到本窗口点击「重新检测」。" },
        "setup_wait_exit_fail" => if en { "Failed while waiting for the installer to exit: {0}" } else { "等待安装程序退出失败: {0}" },
        "setup_verifying" => if en { "The installer has exited; re-detecting Node.js..." } else { "安装程序已退出，正在重新检测 Node.js…" },
        "setup_node_detected" => if en { "Detected Node.js: {0} {1}" } else { "检测到 Node.js：{0} {1}" },
        "setup_node_not_detected" => if en { "The installer exited (code {0}) but node.exe was not detected. Right after installing, PATH may only refresh after a restart — click \"Re-check\" or install manually from {1}." } else { "安装程序已退出（退出码 {0}），但未检测到 node.exe。刚装完可能需要重新打开程序使 PATH 生效；可点击「重新检测」，或到 {1} 手动安装。" },
        "setup_node_cancelled" => if en { "Installation was cancelled (exit code 1602). Try once more, or install manually from https://nodejs.org." } else { "安装被取消（退出码 1602）。可再次尝试一键安装，或到 https://nodejs.org 手动安装。" },
        // 1639 = ERROR_INVALID_COMMAND_LINE。单独一条是为了不再把用户引向「权限/磁盘」。
        "setup_node_bad_cmdline" => if en { "The installer rejected the command line (exit code 1639 = ERROR_INVALID_COMMAND_LINE). This is not a permission or disk-space problem — it means the install location was not handed to the installer correctly. Clear the install location to use the official default, then retry. (Nothing was installed.)" } else { "安装程序拒绝了这条命令行（退出码 1639 = ERROR_INVALID_COMMAND_LINE）。这与权限、磁盘空间都无关 —— 是「安装位置」没能正确交给安装程序。可清空安装位置改用官方默认目录后重试。（本次没有安装任何东西。）" },
        "setup_node_fail_code" => if en { "Installation failed (msiexec exit code {0}). Common causes: insufficient permissions (UAC declined), low disk space. Retry, or download manually from https://nodejs.org." } else { "安装失败（msiexec 退出码 {0}）。常见原因：权限不足（UAC 被拒绝）、磁盘空间不足。可重试或到 https://nodejs.org 手动下载安装。" },
        "setup_word_ok" => if en { "succeeded" } else { "成功" },
        "setup_word_fail" => if en { "failed" } else { "失败" },
        "setup_node_result_line" => if en { "[setup] Guided Node.js installation {0}: {1}" } else { "[setup] Node.js 引导安装{0}：{1}" },

        // ---------- 引导安装 Node.js：自定义安装目录 ----------
        // lbl_node_install_dir 会被当作 path_shape() 的 field 参数拼进 err_path_* 文案
        // （「Node.js 安装位置：不能是驱动器根目录。」），所以它必须是个人能读懂的名字，
        // 不能写成配置键名。
        "lbl_node_install_dir" => if en { "Node.js install location" } else { "Node.js 安装位置" },
        "err_node_dir_chars" => if en { "{0}: the path contains characters Windows does not allow in a folder name (< > \" | ? *, a control character, or a ':' after the drive letter)." } else { "{0}：路径含 Windows 不允许的字符（< > \" | ? *、控制字符，或盘符之后多余的「:」）。" },
        "err_node_dir_too_long" => if en { "The install location is too long ({0} characters, limit {1}): Node.js and npm create several more levels underneath it, which would run into the Windows path limit and fail halfway through." } else { "安装位置过长（{0} 字符，上限 {1}）：Node.js 与 npm 会在其下再建好几层，会撞上 Windows 路径长度限制，导致安装到一半失败。" },
        "err_node_dir_drive" => if en { "{0}: that drive does not exist or is not ready. Pick a folder on an available drive." } else { "{0}：该盘符不存在或未就绪。请选择本机可用磁盘上的目录。" },
        "err_node_dir_system" => if en { "{0}: Node.js cannot be installed into a system location (Windows / ProgramData), nor directly into the Program Files root." } else { "{0}：不能把 Node.js 装进系统位置（Windows / ProgramData），也不能直接装到 Program Files 根目录。" },
        "err_node_dir_is_file" => if en { "{0} already exists and is a file, not a folder." } else { "{0} 已存在，而且是一个文件而不是文件夹。" },
        "setup_dir_using" => if en { "Installing into the chosen location: {0} (the official installer writes there)." } else { "将安装到指定位置：{0}（由官方安装程序写入该目录）。" },
        "setup_word_undetected" => if en { "not detected" } else { "未检测到" },
        "setup_node_dir_mismatch" => if en { "The Node.js installer reported success but did not put node.exe into the chosen location {0}. Actually detected: {1}. The official MSI ignored the custom directory. Uninstall Node.js and reinstall it into that folder." } else { "Node.js 安装程序报告成功，但没有把 node.exe 放进指定目录 {0}。实际检测到：{1}。官方 MSI 未采纳自定义目录。请卸载 Node.js 后重新装到该目录。" },

        // ---------- 引导安装 DSH：自定义安装位置（npm 全局目录，--prefix） ----------
        // 与上面 Node 那套刻意分开：Node 的位置最终变成 msiexec 的 INSTALLDIR，
        // DSH 的位置变成 npm 的 `--prefix` —— 两处文案必须各自回答「改的是谁」，
        // 共用一套会让用户在「安装位置」这个词上分不清当前在装什么。
        // lbl_npm_prefix 同样会被当作 path_shape() 的 field 参数拼进 err_path_* 文案。
        "lbl_npm_prefix" => if en { "DSH install location (npm global directory)" } else { "DSH 安装位置（npm 全局目录）" },
        "err_prefix_chars" => if en { "{0}: the path contains characters Windows does not allow in a folder name (< > \" | ? *, a control character, or a ':' after the drive letter)." } else { "{0}：路径含 Windows 不允许的字符（< > \" | ? *、控制字符，或盘符之后多余的「:」）。" },
        "err_prefix_too_long" => if en { "The install location is too long ({0} characters, limit {1}): npm creates several more levels underneath it, which would run into the Windows path limit and fail halfway through." } else { "安装位置过长（{0} 字符，上限 {1}）：npm 会在其下再建好几层，会撞上 Windows 路径长度限制，导致安装到一半失败。" },
        "err_prefix_drive" => if en { "{0}: that drive does not exist or is not ready. Pick a folder on an available drive." } else { "{0}：该盘符不存在或未就绪。请选择本机可用磁盘上的目录。" },
        "err_prefix_system" => if en { "{0}: DSH cannot be installed into a system location (Windows / ProgramData), nor directly into the Program Files root." } else { "{0}：不能把 DSH 装进系统位置（Windows / ProgramData），也不能直接装到 Program Files 根目录。" },
        "err_prefix_is_file" => if en { "{0} already exists and is a file, not a folder." } else { "{0} 已存在，而且是一个文件而不是文件夹。" },
        "err_prefix_cmd_chars" => if en { "{0}: the path contains the character \"{1}\", which cannot be handed to npm safely. cmd.exe expands %VAR% even inside double quotes, \"!\" is special once delayed expansion is on, and a double quote would break the quoting. Pick a folder name without % ! or quotes." } else { "{0}：路径含字符「{1}」，无法安全地交给 npm。cmd.exe 即使在双引号内也会展开 %VAR%，开启延迟展开时「!」另有含义，双引号则会破坏引号配对。请换一个不含 % ! 与引号的目录名。" },
        "err_prefix_ini_chars" => if en { "{0}: the character \"{1}\" cannot be used here. This location is also written into npm's own config file (~/.npmrc) as the global directory, where npm's ini parser treats \"#\" and \";\" as the start of a comment — the path would be silently truncated to a different folder, and uninstalling would then look in the wrong place." } else { "{0}：不能用字符「{1}」。这个位置还会作为 npm 的全局目录写进 npm 自己的配置文件（~/.npmrc），而 npm 的 ini 解析器把「#」与「;」当作注释起点 —— 路径会被**静默截断成另一个目录**，之后卸载就会去错的地方找。" },
        "err_prefix_mkdir" => if en { "Cannot create the install location {0}: {1}. Pick an existing, writable folder (for example D:\\DSH)." } else { "无法创建安装位置 {0}：{1}。请选择一个已存在、且可写的目录（例如 D:\\DSH）。" },
        // 把安装位置写进 npm 自己的配置：成功 / 本来就一致 / 写不进去（各自都要说清后果）
        "err_npmrc_nopath_prefix" => if en { "Cannot determine npm's user config file (~/.npmrc), so npm's global directory could not be recorded. DSH would end up somewhere plain `npm uninstall -g {0}` cannot reach. Point npm at that folder first (npm config set prefix <folder>), then retry." } else { "无法确定 npm 的用户配置文件（~/.npmrc），没能把 npm 的全局目录记下来 —— 那样装好的 DSH 用裸 `npm uninstall -g {0}` 是卸不掉的。请先用 `npm config set prefix <目录>` 把 npm 指向该目录，再重试。" },
        "setup_prefix_npmrc_written" => if en { "[setup] npm's global directory is now {0} (written into npm's own config, ~/.npmrc). Uninstalling later needs no extra setup: npm uninstall -g {1}." } else { "[setup] 已把 npm 的全局目录设为 {0}（写进 npm 自己的配置 ~/.npmrc）。将来卸载无需额外设置：npm uninstall -g {1}。" },
        // 同上，但发生在「更新 DSH」时：这是旧版本装好的机器被治好的那条路
        // （它们的配置里什么都没留下，裸 npm uninstall -g 至今卸不掉）。
        "update_prefix_npmrc_written" => if en { "[update] Recorded this DSH's directory as npm's global directory ({0}, written into npm's own config). A plain `npm uninstall -g {1}` now finds it." } else { "[update] 已把 DSH 所在目录记为 npm 的全局目录（{0}，写进 npm 自己的配置）。今后裸 `npm uninstall -g {1}` 就能找到它。" },
        "setup_prefix_npmrc_fail" => if en { "DSH was installed, but recording npm's global directory ({0}) in ~/.npmrc failed: {1}. Until that is fixed, plain `npm uninstall -g {2}` will not find it — run `npm config set prefix \"{0}\"` yourself, then uninstall." } else { "DSH 已装好，但没能把 npm 的全局目录（{0}）写进 ~/.npmrc：{1}。在修好这一点之前，裸 `npm uninstall -g {2}` 找不到它 —— 请自行执行 `npm config set prefix \"{0}\"` 后再卸载。" },
        "setup_prefix_effective_mismatch" => if en { "Note: npm still resolves its global directory to {0} instead of {1}, so something else is overriding it (the npm_config_prefix variable, a project-level .npmrc, or a DSH Desktop setting). Uninstalling with `npm uninstall -g {2}` will look in {0}, not {1}." } else { "注意：npm 解析出的全局目录仍是 {0}，而不是 {1} —— 有别的东西在压过它（npm_config_prefix 环境变量、项目级 .npmrc，或 DSH Desktop 的设置）。用 `npm uninstall -g {2}` 卸载会去 {0} 找，而不是 {1}。" },

        // ---------- 首选项：npm 缓存位置（写进 ~/.npmrc 的 cache= 一行） ----------
        "lbl_npm_cache_dir" => if en { "npm cache location" } else { "npm 缓存位置" },
        "err_cache_chars" => if en { "{0}: the path contains characters Windows does not allow in a folder name (< > \" | ? *, a control character, or a ':' after the drive letter)." } else { "{0}：路径含 Windows 不允许的字符（< > \" | ? *、控制字符，或盘符之后多余的「:」）。" },
        "err_cache_too_long" => if en { "The cache location is too long ({0} characters, limit {1}): npm writes content-addressed files more than 150 characters deeper than this folder, and ordinary Windows tools cannot delete paths beyond the classic 260-character limit (Explorer and PowerShell fail; npm itself still works). Keep it short enough that cleanup stays possible." } else { "缓存位置过长（{0} 字符，上限 {1}）：npm 会在这个目录**之下**再写 150 多个字符的内容寻址路径，而超过经典 260 上限后 Windows 的常规工具就删不动了（资源管理器 / PowerShell 都会失败，虽然 npm 自己还能写）。留短一点，将来才清得掉。" },
        "err_cache_drive" => if en { "{0}: that drive does not exist or is not ready. Pick a folder on an available drive." } else { "{0}：该盘符不存在或未就绪。请选择本机可用磁盘上的目录。" },
        "err_cache_system" => if en { "{0}: the npm cache cannot live in a system location (Windows / ProgramData), nor directly in the Program Files root." } else { "{0}：不能把 npm 缓存放在系统位置（Windows / ProgramData），也不能直接放在 Program Files 根目录。" },
        "err_cache_is_file" => if en { "{0} already exists and is a file, not a folder." } else { "{0} 已存在，而且是一个文件而不是文件夹。" },
        "err_cache_cmd_chars" => if en { "{0}: the path contains the character \"{1}\", which cannot be handed to npm safely (cmd.exe expands %VAR% even inside double quotes, and \"!\" is special once delayed expansion is on)." } else { "{0}：路径含字符「{1}」，无法安全地交给 npm（cmd.exe 即使在双引号内也会展开 %VAR%，开启延迟展开时「!」另有含义）。" },
        "err_cache_ini_chars" => if en { "{0}: the character \"{1}\" cannot be used here. This value is written into npm's own config file (~/.npmrc), where npm's ini parser treats \"#\" and \";\" as the start of a comment — a path containing them would be silently truncated to a different folder." } else { "{0}：不能用字符「{1}」。这个值会写进 npm 自己的配置文件（~/.npmrc），而 npm 的 ini 解析器把「#」与「;」当作注释起点 —— 含它们的路径会被**静默截断成另一个目录**。" },
        "err_npmrc_nopath" => if en { "Cannot determine npm's user config file (~/.npmrc), so the npm cache setting was left untouched." } else { "无法确定 npm 的用户配置文件（~/.npmrc），已保持 npm 缓存设置不变。" },
        "err_npmrc_read" => if en { "Cannot read npm's config file {0}: {1}. Nothing was changed (to avoid rewriting your registry/token lines with the wrong encoding)." } else { "无法读取 npm 配置文件 {0}：{1}。为避免用错误的编码重写你的 registry / token 行，本次没有做任何改动。" },
        "err_npmrc_write" => if en { "Cannot write npm's config file {0}: {1}" } else { "无法写入 npm 配置文件 {0}：{1}" },
        "cache_npmrc_written" => if en { "npm cache location set to {0} (written into npm's own config, so terminal npm uses it too)." } else { "npm 缓存位置已设为 {0}（已写入 npm 自己的配置，终端里的 npm 也会用）。" },
        "cache_npmrc_removed" => if en { "Removed the cache setting from npm's config (was {0}); npm falls back to its default location." } else { "已从 npm 配置里删除缓存设置（原值 {0}），npm 回到默认位置。" },
        "cache_npmrc_unchanged" => if en { "npm already uses {0}; its config was left untouched." } else { "npm 配置里已经是 {0}，未做改动。" },
        "cache_npmrc_unchanged_none" => if en { "npm's config has no cache setting; nothing to change." } else { "npm 配置里没有设置缓存位置，无需改动。" },

        // ---------- 首选项：把家目录写入用户环境变量 DSH_HOME ----------
        // 这条只影响「用户另外打开的终端」：本程序启动 DSH（含安全模式）时会显式
        // 注入 DSH_HOME 覆盖继承值，所以文案里必须说清新终端才生效、以及关闭后会回到哪。
        "home_env_written" => if en { "DSH_HOME={0} written to your user environment: a terminal opened from now on uses this home (already-open terminals must be reopened)." } else { "已把 DSH_HOME={0} 写入你的用户环境变量：之后新开的终端里的 dsh 用这个家目录（已开着的终端需新开）。" },
        "home_env_removed" => if en { "Removed DSH_HOME ({0}) from your user environment: a terminal opened from now on falls back to the default home ~/.dsh." } else { "已从用户环境变量里删除 DSH_HOME（原值 {0}）：之后新开的终端里的 dsh 回到默认家目录 ~/.dsh。" },
        "home_env_unchanged" => if en { "Your user environment already has DSH_HOME={0}; nothing was changed." } else { "你的用户环境变量里已经是 DSH_HOME={0}，未做改动。" },
        "home_env_unset" => if en { "Your user environment has no DSH_HOME; nothing to change." } else { "你的用户环境变量里没有 DSH_HOME，无需改动。" },
        "home_env_kept" => if en { "Your user environment already has DSH_HOME={0}, and it does not point at a home this app has configured — it was left untouched (delete it yourself if it is stale)." } else { "你的用户环境变量里已有 DSH_HOME={0}，但它不指向本程序配置过的家目录，已原样保留（若确认过期可自行删除）。" },
        "err_home_env_write" => if en { "Cannot write the user environment variable DSH_HOME: {0}" } else { "无法写入用户环境变量 DSH_HOME：{0}" },
        "err_home_env_delete" => if en { "Cannot delete the user environment variable DSH_HOME: {0}" } else { "无法删除用户环境变量 DSH_HOME：{0}" },
        // DeepSeek OCR 付费开关（第五步-b）：结果文案必含「重启 DSH 后生效」——
        // 环境变量在进程启动时冻结，桥接由插件 spawn 时才继承，不重启看不到新值。
        "deepseek_ocr_written" => if en { "User environment variable DSH_DEEPSEEK_OCR=on written: after restarting DSH, modern documents will go through DeepSeek OCR (¥1.5 per 1,000 pages — this incurs charges)." } else { "已把 DSH_DEEPSEEK_OCR=on 写入用户环境变量：重启 DSH 后，现代件会走 DeepSeek OCR（1.5 元/千页，会产生费用）。" },
        "deepseek_ocr_removed" => if en { "Removed DSH_DEEPSEEK_OCR from your user environment: after restarting DSH, DeepSeek OCR is off (zero cost)." } else { "已从用户环境变量删除 DSH_DEEPSEEK_OCR：重启 DSH 后 DeepSeek OCR 关闭（零花费）。" },
        "deepseek_ocr_unchanged" => if en { "Your user environment already has DSH_DEEPSEEK_OCR set to an on value; nothing was changed (takes effect after restarting DSH if it was changed elsewhere)." } else { "用户环境变量里已经是 DSH_DEEPSEEK_OCR=on，未做改动（若别处改过，重启 DSH 后生效）。" },
        "deepseek_ocr_unset" => if en { "Your user environment has no DSH_DEEPSEEK_OCR; the engine is already off (the default), nothing to change." } else { "用户环境变量里没有 DSH_DEEPSEEK_OCR，本来就是关闭状态（默认），无需改动。" },
        "err_deepseek_env_write" => if en { "Cannot write the user environment variable DSH_DEEPSEEK_OCR: {0}" } else { "无法写入用户环境变量 DSH_DEEPSEEK_OCR：{0}" },
        "err_deepseek_env_delete" => if en { "Cannot delete the user environment variable DSH_DEEPSEEK_OCR: {0}" } else { "无法删除用户环境变量 DSH_DEEPSEEK_OCR：{0}" },

        // ---------- 首选项：npm 全局目录 / 用户 PATH ----------
        // 背景（2026-10-06 真机）：用户自己在 ~/.npmrc 里配了 prefix=D:\Programs\npm、dsh 也装在
        // 那里，但该目录不在 PATH 里 —— 终端敲 `dsh` 报「不是内部或外部命令」，只能用完整路径。
        "lbl_npm_path" => if en { "npm global directory (where global commands such as dsh / pnpm live)" } else { "npm 全局目录（dsh / pnpm 这类全局命令就在那里）" },
        "npm_path_state_in_path" => if en { "{0} — already on your user PATH, so `dsh` works in a terminal." } else { "{0} —— 已在你的用户 PATH 里，终端里可以直接敲 dsh。" },
        "npm_path_state_missing_dir" => if en { "{0} — npm points here, but the folder does not exist (nothing is installed into it yet)." } else { "{0} —— npm 指向这里，但该目录还不存在（里面暂时没有装东西）。" },
        "npm_path_state_not_in_path" => if en { "{0} — NOT on your user PATH: a terminal will not recognise `dsh` (you would have to use its full path). Click the button to add it." } else { "{0} —— 不在你的用户 PATH 里：终端里敲 `dsh` 会提示「不是内部或外部命令」，只能用完整路径。点右侧按钮即可加上。" },
        "npm_path_state_unknown" => if en { "Cannot read npm's global directory (npm missing, or `npm config get prefix` did not answer)." } else { "读不到 npm 的全局目录（npm 缺失，或 `npm config get prefix` 没有回应）。" },
        "btn_npm_path_add" => if en { "Add to user PATH" } else { "加入用户 PATH" },
        "npm_path_added" => if en { "Added {0} to your user PATH. Open a NEW terminal for it to take effect (already-open ones keep the old environment)." } else { "已把 {0} 加入你的用户 PATH。**新开**一个终端才生效（已开着的终端仍是旧环境）。" },
        "npm_path_already" => if en { "{0} is already in your user PATH; nothing changed." } else { "{0} 已在你的用户 PATH 中，未做改动。" },
        "err_npm_path_unknown" => if en { "Cannot determine npm's global directory, so it cannot be added to PATH." } else { "无法确定 npm 的全局目录，无法加入 PATH。" },
        "err_npm_path_missing" => if en { "{0} does not exist, so there is nothing to add to PATH." } else { "{0} 不存在，没有可加入 PATH 的目录。" },
        "err_npm_path_write" => if en { "Cannot add {0} to your user PATH: {1}" } else { "无法把 {0} 加入你的用户 PATH：{1}" },

        // ---------- 首选项：包源（registry）对齐 —— 程序只提示，点按钮才改 ----------
        // 状态行必须带上**比较用的目录**：registry 的答案随 cwd 变（项目级 .npmrc），
        // 不写清楚"在哪儿不一致"，用户没法判断该不该动。
        "reg_line_ok" => if en { "Package sources match: npm and pnpm both use {0}. Compared in {1} — the DSH working directory, whose source is what DSH uses when installing plugins." } else { "包源一致：npm 与 pnpm 都是 {0}。比对在 {1} 进行 —— 那是 DSH 的工作目录，DSH 装插件时用的源以它为准。" },
        "reg_line_diff" => if en { "Package sources differ: npm uses {0}, pnpm uses {1}. Compared in {2} — the DSH working directory, whose source is what DSH uses when installing plugins." } else { "包源不一致：npm 用 {0}，pnpm 用 {1}。比对在 {2} 进行 —— 那是 DSH 的工作目录，DSH 装插件时用的源以它为准。" },
        "reg_line_pnpm_unknown" => if en { "npm uses {0} (checked in {1}), but pnpm's source could not be read." } else { "npm 在 {1} 用 {0}，但读不到 pnpm 的源。" },
        "reg_line_npm_unknown" => if en { "npm's source could not be read in {0}, so there is nothing to align pnpm to." } else { "读不到 {0} 下 npm 的源，没有可对齐的目标。" },
        "reg_line_pnpm_missing" => if en { "pnpm not found — DSH installs plugins through it; align the sources after installing it (use the \"Install pnpm…\" button above)." } else { "未找到 pnpm —— DSH 装插件要用它；装好后再来对齐源（可用上方「安装 pnpm…」一键安装）。" },
        "reg_aligned" => if en { "Set pnpm's source to {1} (was {0}). Future installs record {1} as the source in lock files; already-generated lock files are NOT rewritten." } else { "已把 pnpm 的源从 {0} 改为 {1}。今后安装会在锁文件里记录 {1}；已生成的 package-lock.json / pnpm-lock.yaml 不会被改写（要换源需重新生成）。" },
        "reg_restored" => if en { "Restored pnpm's source to {0}." } else { "已把 pnpm 的源恢复为 {0}。" },
        "reg_unchanged" => if en { "pnpm already uses {0}; nothing was changed." } else { "pnpm 已经在用 {0}，未做改动。" },
        "reg_prev_lost" => if en { "(Could not record the previous value {0}: the restore button will be unavailable.)" } else { "（未能记录原值 {0}：本次的「恢复」按钮将不可用。）" },
        "err_reg_npm_read" => if en { "Cannot read npm's source in {0}. Nothing was changed." } else { "读不到 {0} 下 npm 生效的源，本次没有做任何改动。" },
        "err_reg_pnpm_missing" => if en { "pnpm not found, so its source cannot be aligned." } else { "未找到 pnpm，无法对齐它的源。" },
        "err_reg_apply" => if en { "pnpm rejected the new source: {0}" } else { "pnpm 拒绝写入新源：{0}" },
        "err_reg_verify" => if en { "Verification after writing failed: expected {0}, pnpm still reports {1} (something else is overriding it, such as a project .npmrc or the npm_config_registry variable)." } else { "写入后核对不符：期望 {0}，pnpm 实际仍报 {1}（有别的东西在压过它，例如项目级 .npmrc 或 npm_config_registry 环境变量）。" },
        "err_reg_prev_none" => if en { "No recorded original source to restore (only a value recorded by \"Align\" can be restored)." } else { "没有记录过 pnpm 的原源，无法恢复（只有点过「对齐」才会有可恢复的记录）。" },
        "err_reg_url" => if en { "\"{0}\" is not a usable source address (must start with http:// or https://)." } else { "「{0}」不是可用的源地址（必须以 http:// 或 https:// 开头）。" },
        "err_reg_url_empty" => if en { "The source address is empty." } else { "源地址为空。" },
        "err_reg_url_char" => if en { "\"{0}\" cannot be used: it contains \"{1}\". pnpm stores this value in an ini-style file where \"#\" and \";\" start a comment, and whitespace breaks the line — either way the value read back would differ from what was written." } else { "「{0}」不能用：其中含字符「{1}」。pnpm 把这个值存在 ini 风格的文件里，「#」「;」是注释起点、空白会断行 —— 两种都会导致**读回来的值与写进去的不一样**。" },

        // ---------- 首次运行引导：DSH ----------
        "err_task_busy" => if en { "An install task is already running" } else { "已有安装任务正在进行" },
        "setup_npm_missing" => if en { "npm.cmd not found ({0}). Install Node.js (which includes npm) first — the first-run wizard can do it in one click." } else { "未找到 npm.cmd（{0}）。请先安装 Node.js（含 npm）—— 首装向导可一键安装。" },
        // setup_dsh_executing 的模板在下面「自定义安装位置」一节（命令行回显改成整串参数）
        "setup_npm_spawn_fail" => if en { "npm failed to start: {0} (wrong path or missing permission?)" } else { "npm 启动失败: {0}（路径错误或权限不足？）" },
        "setup_npm_timeout" => if en { "npm install timed out (15 minutes) and was aborted. Check your network and retry, or run the install command manually." } else { "npm 安装超时（15 分钟），已中止。请检查网络后重试，或手动执行安装命令。" },
        "setup_npm_wait_fail" => if en { "Failed while waiting for npm to exit: {0}" } else { "等待 npm 退出失败: {0}" },
        "setup_dsh_success_msg" => if en { "DSH installed globally: {0}" } else { "DSH 全局安装成功：{0}" },
        "setup_dsh_ok_log" => if en { "[setup] DSH global install succeeded." } else { "[setup] DSH 全局安装成功。" },
        "setup_dsh_notfound" => if en { "npm reported success but dsh.cmd was not found. Click \"Re-check\", or restart this app." } else { "npm 报告成功但未找到 dsh.cmd。可点击「重新检测」，或重启程序后再试。" },
        "setup_dsh_fail_code" => if en { "npm install -g {0} failed (exit code {1}). Common causes: no network, npm registry unreachable, insufficient permission for the global dir. See the log, or copy the command and run it yourself." } else { "npm install -g {0} 失败（退出码 {1}）。常见原因：无网络、npm 源不可达、全局目录权限不足。详见日志，也可复制命令手动执行。" },
        // 自定义安装位置：命令行回显、装后核对、用户 PATH
        // {1} 是**真正的参数表**（含 --prefix / --cache，见 process.rs::dsh_install_args），
        // 所以文案里只留一个占位符，不自己拼选项 —— 日志与真正执行的命令永远一致。
        "setup_dsh_executing" => if en { "[setup] Running: \"{0}\" {1}" } else { "[setup] 正在执行: \"{0}\" {1}" },
        "setup_dsh_prefix_using" => if en { "Installing DSH into the chosen location: {0}. It is recorded in npm's own config as npm's global directory, so terminal npm installs there too — and uninstalling later needs no extra flags." } else { "将把 DSH 装到指定位置：{0}。该目录会记入 npm 自己的配置，成为终端 npm 也使用的全局目录 —— 将来卸载无需额外参数。" },
        "setup_dsh_mismatch" => if en { "npm reported success but dsh.cmd was not found in the chosen location {0}. Actually detected: {1}. Copy the command from the log and run it in a terminal to see the real error, or clear the install location to use npm's default directory." } else { "npm 报告成功，但在指定目录 {0} 里没找到 dsh.cmd。实际检测到：{1}。可从日志里复制命令到终端执行，看真实报错；也可以清空安装位置改用 npm 默认目录。" },
        "setup_path_added" => if en { "[launcher] Added {0} to your user PATH, so `dsh` also works in a terminal (system PATH untouched)." } else { "[launcher] 已把 {0} 加入你的用户 PATH，终端里也能直接使用 dsh（未改动系统 PATH）。" },
        "setup_path_already" => if en { "[launcher] {0} is already in your user PATH; nothing changed." } else { "[launcher] {0} 已在用户 PATH 中，无需改动。" },
        "setup_path_add_fail" => if en { "DSH was installed, but adding {0} to your user PATH failed: {1}. This app still starts DSH by its full path; to use `dsh` in a terminal you may need to add that folder to PATH yourself." } else { "DSH 已装好，但把 {0} 写入用户 PATH 失败：{1}。本程序仍会用完整路径启动 DSH；若要在终端里直接使用 dsh，请自行把该目录加入 PATH。" },
        "log_setup_done" => if en { "[launcher] First-run setup finished; configuration saved." } else { "[launcher] 初始化引导已完成，配置已写入。" },

        // ---------- 卸载 DSH（首选项最底部那个入口） ----------
        // Rust 这边只有错误路径与日志：结果页/追问弹窗的文案在前端词典（要跟着界面语言走，
        // 而结构化的 UninstallReport 已经把「删了什么」交回前端）。
        "err_uninstall_nodsh" => if en { "Cannot work out where DSH is installed (the detected path {0} is not usable). Run `npm uninstall -g {1}` in a terminal yourself, or re-check the environment and try again." } else { "无法确定 DSH 装在哪里（检测到的路径 {0} 不可用）。请在终端里自行执行 `npm uninstall -g {1}`，或点「重新检测」后重试。" },
        "err_uninstall_npm" => if en { "Cannot find npm.cmd ({0}), so DSH cannot be uninstalled through npm. Run `npm uninstall -g <package>` in a terminal yourself." } else { "未找到 npm.cmd（{0}），无法通过 npm 卸载 DSH。请在终端里自行执行 `npm uninstall -g <包名>`。" },
        "log_uninstall_ok" => if en { "[uninstall] DSH global package removed, and the leftovers were cleaned up (empty scope folder / npm config)." } else { "[uninstall] DSH 全局包已卸载，并已收尾（空 scope 目录 / npm 配置）。" },
        "log_uninstall_fail" => if en { "[uninstall] npm uninstall failed: {0}" } else { "[uninstall] npm 卸载失败：{0}" },
        // 退出码 0 但东西还在（`npm uninstall -g --prefix X <包>` 在 X 里没装这个包时照样返回 0）
        "log_uninstall_no_effect" => if en { "[uninstall] npm reported success but the package is still present in {0} (npm exits 0 for \"nothing to remove\" too). npm said: {1}" } else { "[uninstall] npm 报告成功，但包仍在 {0} 里（npm 对「没有可删的东西」同样返回 0）。npm 的输出：{1}" },
        // 收尾删空目录失败：这是「界面说删干净了、磁盘上还留着空目录」唯一能留下的证据。
        // {1} = 系统给的具体原因（被占用 / 权限 / 其实非空）。没有它就只有一句笼统的「失败」，
        // 而 GUI 程序没有控制台，那种日志等于没有线索（上一次真机现场就是这样）。
        "log_uninstall_dir_remove_fail" => if en { "[uninstall] The folder {0} could not be removed (3 attempts): {1}" } else { "[uninstall] 目录 {0} 试了 3 次仍未删除：{1}" },
        // 2026-10-07 真机现场：DSH 装在 npm 自己的默认全局目录里（向导装完的常态）时，
        // 旧代码因为「等于默认目录 → 推导不出 target」而整段跳过收尾，残留一个空
        // @deepseek-ai 目录却报成功。现在这条只在三级来源都推不出目录时才会出现，
        // 必须留痕 —— 否则用户看到的仍然是「报成功、目录还在」。
        "log_uninstall_cleanup_skipped" => if en { "[uninstall] Could not work out which folder to tidy up in (dsh.cmd's location, npm's global directory and the prefix= line in ~/.npmrc were all unavailable), so the emptied @deepseek-ai folder may still be there." } else { "[uninstall] 没能确定要在哪个目录做收尾（dsh.cmd 所在目录、npm 解析出的全局目录、~/.npmrc 里的 prefix= 三条线索都不可用），残留的空 @deepseek-ai 目录可能仍在。" },
        // 单个 pnpm 文件删除失败（方案 B 里要删 PNPM_HOME 下的脚本，多半需要管理员权限）
        "log_uninstall_pnpm_file_fail" => if en { "[uninstall] Could not remove {0}: {1}" } else { "[uninstall] 未能删除 {0}：{1}" },
        // 提权链路：用户点「以管理员身份重试」之后的三种结局都必须说清楚。
        // 「用户点了否」尤其不能含糊 —— 那是用户的决定，要让他知道可以随时再试。
        "log_uninstall_pnpm_elevating" => if en { "[uninstall] Requesting administrator rights to remove the pnpm files from a system folder — please confirm the UAC prompt." } else { "[uninstall] 正在请求管理员权限，以删除系统目录里的 pnpm 文件 —— 请在 UAC 提示中确认。" },
        "log_uninstall_pnpm_elevate_denied" => if en { "[uninstall] Administrator rights were not granted (the UAC prompt was declined, or is unavailable), so nothing was removed. You can try again at any time." } else { "[uninstall] 未获得管理员权限（UAC 提示被拒绝，或不可用），因此没有删除任何文件。你可以随时重试。" },
        "err_uninstall_pnpm_bad_target" => if en { "Refusing to delete those paths with administrator rights: they are not recognisable pnpm files. This is a bug in DSH Desktop — please report it." } else { "拒绝以管理员权限删除这些路径：它们不是可识别的 pnpm 文件。这是 DSH Desktop 的缺陷，请反馈。" },
        "log_uninstall_pnpm_ok" => if en { "[uninstall] pnpm global package removed." } else { "[uninstall] pnpm 全局包已卸载。" },
        "log_uninstall_pnpm_fail" => if en { "[uninstall] pnpm uninstall failed: {0}" } else { "[uninstall] pnpm 卸载失败：{0}" },
        // pnpm 不在我们试过的全局目录里（真机上它可能装在 Node 自己的安装目录）
        "log_uninstall_pnpm_elsewhere" => if en { "[uninstall] pnpm is not in the npm global directory this app manages; it was found at {0} instead, so it was left alone." } else { "[uninstall] pnpm 不在本程序管理的 npm 全局目录里：实际找到的是 {0}，因此没有动它。" },
        // 所有候选目录都没有 pnpm.cmd：它根本不是 npm 全局装的（例如 corepack / 独立安装器）
        "log_uninstall_pnpm_not_found" => if en { "[uninstall] pnpm is not installed in any npm global directory on this machine (not even Node's own folder), so there was nothing to uninstall. npm said: {0}" } else { "[uninstall] pnpm 不在本机任何一个 npm 全局目录里（连 Node 自身的安装目录里也没有），因此没有可卸载的东西。npm 的输出：{0}" },
        // 找到了、也试过删，但还在（多半需要管理员权限）
        "log_uninstall_pnpm_giveup" => if en { "[uninstall] Could not remove pnpm, which is at {0} (every npm global directory on this machine was tried). It may need administrator rights, or it was installed by something other than npm. npm said: {1}" } else { "[uninstall] 未能卸载 pnpm，它的位置是 {0}（本机所有 npm 全局目录都试过了）。可能该目录需要管理员权限，或它不是 npm 装的。npm 的输出：{1}" },

        // ---------- 引导安装 pnpm（Node 就绪后补装 / 向导「缺少 pnpm」一步） ----------
        "setup_pnpm_npm_missing" => if en { "npm.cmd was not found, so pnpm cannot be installed. Install Node.js first." } else { "未找到 npm.cmd，无法安装 pnpm。请先安装 Node.js。" },
        // {0} = npm 的实际路径；文案里把参数固定成 `install -g pnpm`，与真正执行的一致
        "setup_pnpm_executing" => if en { "[setup] Running: \"{0}\" install -g pnpm" } else { "[setup] 正在执行: \"{0}\" install -g pnpm" },
        "setup_pnpm_fail" => if en { "npm install -g pnpm failed: {0}" } else { "npm install -g pnpm 执行失败：{0}" },
        "setup_pnpm_verifying" => if en { "npm has exited; re-detecting pnpm..." } else { "npm 已退出，正在重新检测 pnpm…" },
        "setup_pnpm_detected" => if en { "Detected pnpm: {0}" } else { "检测到 pnpm：{0}" },
        "setup_pnpm_notfound" => if en { "npm reported success but pnpm was not found. Click \"Re-check\", or restart this app." } else { "npm 报告成功但未找到 pnpm。可点击「重新检测」，或重启程序后再试。" },
        "setup_pnpm_too_old_after" => if en { "pnpm was installed ({0}), but it is still below the required {1}: the npm registry (or its mirror/cache) served an old version. Run `npm install -g pnpm@latest` yourself, or point npm at the official registry and retry." } else { "pnpm 已装上（{0}），但仍低于本程序要求的 {1} —— npm 源（或其镜像 / 离线缓存）给的是旧版。可自行执行 `npm install -g pnpm@latest`，或把 npm 指向官方源后重试。" },
        "setup_pnpm_auto_ok" => if en { "pnpm was installed right after Node.js: {0} (use it later to install DSH plugins)." } else { "已在装好 Node.js 后自动安装 pnpm：{0}（之后可用它安装 DSH 插件）。" },
        "setup_pnpm_auto_fail" => if en { "Node.js is installed, but the automatic pnpm install failed: {0}. You can retry it from the pnpm step in this wizard." } else { "Node.js 已装好，但自动安装 pnpm 失败：{0}。可在本向导的「缺少 pnpm」一步重试。" },
        "setup_pnpm_result_line" => if en { "[setup] Guided pnpm installation {0}: {1}" } else { "[setup] pnpm 引导安装{0}：{1}" },

        // ---------- 首选项「Python 环境」块：状态检测 + 基本安装 / 数据分析扩展包 ----------
        // lbl_python_install_dir 同样被当作 path_shape() 的 field 参数拼进 err_path_* 文案
        // （「Python 安装位置：不能是驱动器根目录。」），所以它必须是个人能读懂的名字。
        "lbl_python_install_dir" => if en { "Python install location" } else { "Python 安装位置" },
        "err_py_dir_too_long" => if en { "The install location is too long ({0} characters, limit {1}): the Python standard library and site-packages create several more levels underneath it, which would run into the Windows path limit and fail halfway through." } else { "安装位置过长（{0} 字符，上限 {1}）：Python 标准库与 site-packages 会在其下再建好几层，会撞上 Windows 路径长度限制，导致安装到一半失败。" },
        "err_py_dir_system" => if en { "{0}: Python cannot be installed into a system location (Windows / ProgramData) or anywhere under Program Files — this app installs Python for the current user WITHOUT elevation, so the installer could not write there. Choose another folder (e.g. D:\\Python314)." } else { "{0}：不能把 Python 装进系统位置（Windows / ProgramData），也不能装到 Program Files 及其子目录 —— 本程序是「装给当前用户、不弹 UAC」的，那个权限写不进去。请改选别的目录（例如 D:\\Python314）。" },
        // OnlyOffice 的安装目录（office.rs，§3.2）：走 UAC 的系统级整机安装，
        // Program Files 子目录是官方默认位置、必须放行 —— 文案因此与 Python 刻意相反
        "lbl_office_install_dir" => if en { "OnlyOffice install location" } else { "OnlyOffice 安装位置" },
        "err_office_dir_too_long" => if en { "The install location is too long ({0} characters, limit {1})." } else { "安装位置过长（{0} 字符，上限 {1}）。" },
        "err_office_dir_system" => if en { "{0}: OnlyOffice cannot be installed into a system location (Windows / ProgramData), nor into the Program Files folder itself." } else { "{0}：不能把 OnlyOffice 装进系统位置（Windows / ProgramData），也不能装到 Program Files 根目录本身。" },
        // —— 基本安装：本体 ——
        "setup_py_detect" => if en { "Checking the Python environment on this machine..." } else { "正在检查本机 Python 环境…" },
        "setup_py_skip" => if en { "Python {0} is already installed ({1}); keeping it and skipping the installer." } else { "本机已有 Python {0}（{1}），跳过本体安装。" },
        "setup_py_resolved" => if en { "[setup] Newest stable Python on python.org: {0}" } else { "[setup] python.org 当前最新稳定版 Python：{0}" },
        "setup_py_resolve_fallback" => if en { "[setup] Cannot resolve the newest Python version ({0}); using the pinned {1} instead." } else { "[setup] 未能解析最新 Python 版本（{0}），改用固定版本 {1}。" },
        "setup_py_version_capped" => if en { "[setup] The newest stable Python {0} is above the supported ceiling (3.14); using {1} instead — markitdown 0.1.x requires <3.15, otherwise pip would silently downgrade it to the unverified 0.0.2 packaging." } else { "[setup] 最新稳定版 Python {0} 超过支持上限（3.14），改用 {1} —— markitdown 0.1.x 要求 <3.15，装在 3.15+ 上 pip 会把它静默解回未经验证的 0.0.2 打包。" },
        "setup_py_no_version_entry" => if en { "no \"Download Python X.Y.Z\" entry found on the download page (page layout may have changed)" } else { "下载页上未找到「Download Python X.Y.Z」（页面可能已改版）" },
        // —— 基本安装：下载与校验（与 Node 那条路同一条纪律：拿不到哈希就不装） ——
        "setup_py_hash_dl_fail" => if en { "Cannot download the official release page to read the SHA-256 ({0}: {1}). Refusing to install an unverified file — check your network and retry." } else { "无法下载官方发布页以获取 SHA-256（{0}：{1}）。为避免安装未经验证的文件已中止 —— 请检查网络后重试。" },
        "setup_py_hash_missing" => if en { "The official release page has no SHA-256 for {0} ({1}). Refusing to install an unverified file; if you want this version, download it manually from python.org." } else { "官方发布页上找不到 {0} 的 SHA-256（{1}）。为避免安装未经验证的文件已中止；如确需该版本，请到 python.org 手动下载安装。" },
        "setup_py_bad_version" => if en { "Refusing to install: the resolved Python version \"{0}\" is not a plain numeric version string." } else { "拒绝安装：解析出的 Python 版本号「{0}」不是合法的纯数字版本串。" },
        "setup_py_hash_mismatch" => if en { "SHA-256 mismatch for {0}! Official page: {1} Downloaded: {2} The file was deleted and installation aborted — the download may have been tampered with (proxy/network interference). Retry, or install manually from python.org." } else { "{0} 的 SHA-256 与官方发布页不一致！官方记录：{1} 实际下载：{2} 已删除该文件并中止安装 —— 下载可能被篡改（代理/网络劫持）。可稍后重试，或到 python.org 手动安装。" },
        "setup_py_dl_start" => if en { "Downloading the official Python v{0} installer: {1}" } else { "开始下载官方 Python v{0} 安装包：{1}" },
        // —— 安装包跨运行缓存（与 OnlyOffice 同一套根目录，子目录 dsh-python，按版本命名） ——
        "setup_py_cache_hit" => if en { "Reusing the cached Python v{0} installer ({1}); skipping the download..." } else { "复用已缓存的 Python v{0} 安装包（{1}），跳过下载…" },
        "setup_py_cache_saved" => if en { "[setup] Cached the Python v{0} installer to {1} for the next install." } else { "[setup] 已把 Python v{0} 安装包缓存到 {1}，下次安装可直接复用。" },
        "setup_py_cache_invalid" => if en { "[setup] The cached Python v{0} installer at {1} is stale (size/hash mismatch); removed it and downloading again." } else { "[setup] 缓存里的 Python v{0} 安装包（{1}）已失效（体积/哈希不符），已删除并重新下载。" },
        "setup_py_cache_skip" => if en { "[setup] Cannot write the Python installer cache ({0}); installing from the fresh download, caching disabled for this run." } else { "[setup] 无法写入 Python 安装包缓存（{0}），本次改为照常下载安装、不缓存。" },
        // —— 基本安装：跑官方安装程序 ——
        // 「安装的页面要显示安装进程」→ /passive 画出进度窗口，这条文案要提前说清是谁弹的窗口
        "setup_py_launch" => if en { "Download finished. Launching the official Python installer — its window shows the progress; wait until it completes..." } else { "下载完成，正在启动官方 Python 安装程序 —— 安装窗口会显示进度，请等待其完成…" },
        "setup_py_launch_fail" => if en { "Cannot launch the Python installer: {0}. Install manually from {1}, then click \"Re-check\"." } else { "无法启动 Python 安装程序：{0}。可到 {1} 手动安装后点击「重新检测」。" },
        "setup_py_install_timeout" => if en { "Timed out waiting for the Python installer (30 minutes); giving up. Install manually from https://www.python.org/downloads/." } else { "等待 Python 安装程序完成超时（30 分钟），已中止等待。可到 https://www.python.org/downloads/ 手动安装。" },
        // —— 基本安装：装后核对（安装程序返回 0 ≠ 装到了指定位置） ——
        "setup_py_verifying" => if en { "The installer has exited; re-detecting Python..." } else { "安装程序已退出，正在重新检测 Python…" },
        "setup_py_path_refreshed" => if en { "[launcher] Python has updated the system PATH; this app refreshed its own PATH ({0} new dir(s)) so `python -m pip` resolves the interpreter just installed." } else { "[launcher] Python 已写入系统 PATH，本进程 PATH 同步刷新（新增 {0} 个目录），后续 `python -m pip` 才找得到刚装的解释器。" },
        "setup_py_detected" => if en { "Detected Python: {0} {1}" } else { "检测到 Python：{0} {1}" },
        "setup_py_not_detected" => if en { "The installer exited (code {0}) but python.exe was not detected. PATH may only refresh after a restart — click \"Re-check\", or install manually from {1}." } else { "安装程序已退出（退出码 {0}），但未检测到 python.exe。PATH 可能要重新打开程序才生效；可点击「重新检测」，或到 {1} 手动安装。" },
        "setup_py_dir_mismatch" => if en { "The Python installer reported success but did not put python.exe into the chosen location {0}. Actually detected: {1}. The official installer ignored the custom location — clear it to use the default, then retry." } else { "Python 安装程序报告成功，但没有把 python.exe 放进指定目录 {0}。实际检测到：{1}。官方安装程序未采纳自定义位置 —— 可清空安装位置改用默认后重试。" },
        "setup_py_cancelled" => if en { "Installation was cancelled (exit code 1602). Try once more, or install manually from python.org." } else { "安装被取消（退出码 1602）。可再点一次「基本安装」，或到 python.org 手动安装。" },
        "setup_py_bad_cmdline" => if en { "The Python installer rejected the command line (exit code 1639). Clear the install location to use the official default, then retry. (Nothing was installed.)" } else { "Python 安装程序拒绝了这条命令行（退出码 1639）。可清空安装位置改用官方默认目录后重试。（本次没有安装任何东西。）" },
        "setup_py_fail_code" => if en { "The Python installer failed (exit code {0}). Common causes: the installer is still running, insufficient permission, low disk space. Retry, or install manually from python.org." } else { "Python 安装失败（退出码 {0}）。常见原因：安装程序仍在运行、权限不足、磁盘空间不够。可重试，或到 python.org 手动安装。" },
        // —— pip（输出逐行进 python-log，失败时用户能看见最后一屏） ——
        "setup_py_missing" => if en { "Python is not available yet — run \"Basic install\" in Preferences first." } else { "还没有可用的 Python —— 请先在首选项里点击「基本安装」。" },
        "setup_py_pip_start" => if en { "Installing Python packages: {0}" } else { "正在安装 Python 包：{0}" },
        "setup_py_pip_ok" => if en { "Python packages installed: {0}" } else { "Python 包安装完成：{0}" },
        "setup_py_pip_fail" => if en { "pip failed for: {0} — see the output above for the reason (usually no network, or this Python is too old for that package version)." } else { "pip 安装失败：{0} —— 具体原因见上方输出（通常是无网络，或这个 Python 版本过老装不了该包的新版本）。" },
        "setup_py_result_line" => if en { "[setup] Python setup {0}: {1}" } else { "[setup] Python 环境{0}：{1}" },
        // —— pip uninstall（用户主动清理；只删点名的包，不动依赖） ——
        "setup_py_unpip_start" => if en { "Uninstalling Python packages: {0}" } else { "正在卸载 Python 包：{0}" },
        "setup_py_unpip_ok" => if en { "Python packages uninstalled: {0}" } else { "Python 包卸载完成：{0}" },
        // 卸载扩展包后的健康检查（走 py-bridge 的 magika 占位路径，不裸 import markitdown）：
        // 判据是 `import markitdown_tools` 且 `_converter()` 能拿到 MarkItDown。
        "setup_py_health_ok" => if en { "[setup] Health check passed: the Python bridge can still import and build its markitdown converter." } else { "[setup] 健康检查通过：Python 桥接仍能导入并构造 markitdown 转换器。" },
        "setup_py_health_fail" => if en { "[setup] Health check failed after uninstalling the data-analysis extras: {0}. numpy is a required dependency of markitdown (via magika → onnxruntime) — re-run \"Install data-analysis extras\" to restore it." } else { "[setup] 卸载数据分析扩展包后健康检查未通过：{0}。numpy 是 markitdown 的必需依赖（经 magika → onnxruntime），可重新点「安装数据分析扩展包」补回。" },
        "setup_py_health_spawn" => if en { "Could not start the health-check interpreter: {0}" } else { "无法启动健康检查解释器：{0}" },
        "setup_py_health_timeout" => if en { "The health check timed out after 90 s (the import may be hung); see desktop.log." } else { "健康检查超过 90 秒未完成（导入可能卡住），详见 desktop.log。" },
        "setup_py_uninstall_bridge" => if en { "Removing the Python capability bridge (plugin + released code)…" } else { "正在移除 Python 能力桥接（插件 + 已释放的代码）…" },
        // 安装线程 panic 时的兜底文案：不发这一条，前端的两颗按钮会永远停在「安装中」
        "setup_py_panicked" => if en { "The install task hit an internal error (panic) and was aborted; the busy state has been released so you can retry. Details are in desktop.log." } else { "安装任务内部出错（panic），已中止并释放「安装中」状态，可重试。详情见 desktop.log。" },

        // —— Python 能力桥接（markitdown / 办公库 → DSH 工具；见 py_bridge.rs） ——
        // 「释放/注册」这两条是**基本安装的后续阶段**：走同一条 setup-status 通道，
        // 设置页进度区才会从 pip 那一步继续往下走。
        "py_bridge_released" => if en { "[setup] Released the Python capability bridge code to {0}" } else { "[setup] 已把 Python 能力桥接代码释放到 {0}" },
        "py_bridge_bundle_released" => if en { "[setup] Released the registration bundle to {0}" } else { "[setup] 已把注册用插件包释放到 {0}" },
        "py_magika_stub_linked" => if en { "[setup] Linked the magika stub into the interpreter's site-packages ({0}) — your own scripts can now `import magika_stub` before importing markitdown." } else { "[setup] 已把 magika 占位链接进解释器的 site-packages（{0}）—— 你自己的脚本现在可以先 `import magika_stub` 再 import markitdown。" },
        "py_bridge_registered" => if en { "Python capability bridge registered into profile \"{0}\". Restart DSH to load the new tools (they appear as convert_file_to_markdown and friends)." } else { "Python 能力桥接已注册进 profile「{0}」。重启 DSH 后新工具才会生效（会出现 convert_file_to_markdown 等工具）。" },
        "py_bridge_deferred" => if en { "DSH is currently running, so the bridge was not registered yet — it will be activated automatically after you restart DSH. (interpreter: {0})" } else { "DSH 正在运行，桥接暂未注册 —— 将在重启后进入 DSH 时自动激活。（解释器：{0}）" },
        "py_bridge_activate_no_python" => if en { "Bridge code awaits activation but no Python interpreter was found (pending flag: {0})." } else { "桥接待激活，但找不到 Python 解释器（pending 标记：{0}）。" },
        "py_bridge_no_dsh" => if en { "Cannot find the dsh executable, so the bridge was NOT registered. It will be retried automatically next time DSH starts. (looked for: {0})" } else { "找不到 dsh 可执行文件，桥接**未**注册。将在下次启动 DSH 时自动重试。（找过：{0}）" },
        "py_bridge_register_fail" => if en { "Could not register the Python bridge: {0}. It will be retried the next time DSH starts (interpreter: {1})." } else { "注册 Python 能力桥接失败：{0}。将在下次启动 DSH 时自动重试（解释器：{1}）。" },
        "py_bridge_pack_fail" => if en { "Could not package the Python bridge bundle (npm pack): {0}." } else { "打包 Python 能力桥接失败（npm pack）：{0}。" },
        "py_bridge_bad_profile" => if en { "Refusing to use profile \"{0}\": it is either the reserved \"desktop\" profile or not a valid profile name." } else { "拒绝使用 profile「{0}」：它要么是保留的「desktop」，要么不是合法的 profile 名。" },
        "py_bridge_write_fail" => if en { "Cannot write {0}: {1}" } else { "无法写入 {0}：{1}" },
        // —— 卸载（用户主动清理） ——
        "py_bridge_removed" => if en { "Removed the Python bridge plugin from profile \"{0}\". Restart DSH to drop its tools from the current session." } else { "已把 Python 桥接插件从 profile「{0}」里摘掉。重启 DSH 后本会话里的那些工具才会消失。" },
        "py_bridge_remove_fail" => if en { "Could not remove the Python bridge plugin: {0}. The released code was still deleted; the profile may still list the plugin." } else { "摘掉 Python 桥接插件失败：{0}。已释放的代码仍然删掉了，但 profile 里可能还留着这条插件记录。" },
        "py_bridge_no_profile" => if en { "Could not determine which profile the bridge was registered in, so the plugin was not removed (the released code was still deleted)." } else { "没能确定桥接注册在哪个 profile 里，因此插件未摘除（已释放的代码仍然删掉了）。" },
        "py_bridge_dir_removed" => if en { "Deleted {0}" } else { "已删除 {0}" },
        "py_bridge_dir_remove_fail" => if en { "Cannot delete {0}: {1}" } else { "无法删除 {0}：{1}" },
        "py_bridge_dir_remove_locked" => if en { "Could not delete {0} ({1}) — the bridge process was still running and holding that folder. The files inside are gone; the empty folder will be removed the next time DSH starts." } else { "无法删除 {0}（{1}）—— 桥接进程当时还在运行、占着那个目录。里面的文件已经删光，空目录会在下次启动 DSH 时清掉。" },
        "py_bridge_stale_dirs_removed" => if en { "Cleaned up leftover empty bridge folders: {0}" } else { "已清理残留的空桥接目录：{0}" },
        // 状态行（前端只显示 message，不自己拼文案）
        "py_bridge_not_installed" => if en { "Not installed: click \"Basic install\" first." } else { "尚未安装：请先点「基本安装」。" },
        "py_bridge_needs_release" => if en { "The Python libraries are installed; the capability bridge code has not been deployed yet." } else { "Python 库已装好，但能力桥接代码还没有部署。" },
        "py_bridge_pending_activate" => if en { "Bridge code deployed; waiting to be activated (it activates automatically after you restart DSH)." } else { "桥接代码已部署，等待激活（重启后进入 DSH 时会自动激活）。" },
        "py_bridge_active" => if en { "Active: the AI can already call convert_file_to_markdown and the other Python tools." } else { "已激活：AI 现在就能调用 convert_file_to_markdown 等 Python 工具。" },

        // ---------- OnlyOffice 能力桥接（Document Server 一键安装 / 卸载 / 探测；office.rs，§3） ----------
        // 状态行：Document Server 事实（第一行）
        "office_ds_missing" => if en { "Not installed. Click \"Install OnlyOffice\" below for a one-click install (community edition, local-only 127.0.0.1)." } else { "未安装。点下方「安装 OnlyOffice」一键安装（社区版，本机 127.0.0.1，不对外网开放）。" },
        "office_ds_ok" => if en { "Installed {0} ({1}, {2}, {3})" } else { "已安装 {0}（{1}，{2}，{3}）" },
        "office_ver_unknown" => if en { "version unknown" } else { "版本未知" },
        "office_svc_running" => if en { "all 4 services running" } else { "4 个服务运行中" },
        "office_svc_partial" => if en { "{0}/{1} services running" } else { "{0}/{1} 个服务运行中" },
        "office_svc_none" => if en { "services not running" } else { "服务未运行" },
        "office_health_ok" => if en { "health check passed" } else { "健康检查通过" },
        "office_health_fail" => if en { "health check failed" } else { "健康检查未通过" },
        // 状态行：AI 桥接插件的事实（第二行）
        "office_bridge_missing" => if en { "AI document bridge not deployed. It ships with the OnlyOffice install." } else { "AI 文档桥接插件未部署。随「安装 OnlyOffice」一起部署。" },
        "office_bridge_needs_release" => if en { "The bridge is still registered but its files are gone; it will be repaired automatically the next time DSH starts." } else { "插件仍有注册残留但文件已丢失，进入 DSH 时会自动修复。" },
        "office_bridge_pending" => if en { "Deployed, waiting to be activated (registers automatically the next time DSH starts)." } else { "已部署，等待激活（重启 DSH 后进入时自动注册）。" },
        "office_bridge_registered_pending" => if en { "Registered into profile \"{0}\"; the AI tools appear after DSH restarts." } else { "已注册进 profile「{0}」：DSH 重启后 AI 即可调用 office_* 工具。" },
        "office_bridge_active" => if en { "Active (profile \"{0}\"): the AI can already call office_status / office_open and the other Office tools." } else { "已激活（profile「{0}」）：AI 现在就能调用 office_status / office_open 等六个工具。" },
        // 安装流水线（§3.3 ①-⑥）
        "office_step_download" => if en { "Downloading the OnlyOffice installer (~874 MB)..." } else { "正在下载 OnlyOffice 安装包（约 874 MB）…" },
        "office_dl_retry" => if en { "Download attempt {0} failed ({1}); resuming..." } else { "第 {0} 次下载中断（{1}），断点续传重试…" },
        "office_dl_fail" => if en { "Could not download the OnlyOffice installer ({0}). Download it manually from {1} and rerun setup." } else { "OnlyOffice 安装包下载失败（{0}）。可到 {1} 手动下载后重试。" },
        "office_dl_attempts" => if en { "10 attempts exhausted" } else { "已重试 10 次" },
        "office_dl_cache_hit" => if en { "Reusing the cached installer {0}; skipping the 874 MB download..." } else { "复用已缓存的安装包 {0}，跳过 874 MB 下载…" },
        "office_step_verify" => if en { "Verifying the installer (size / SHA-256 / Authenticode)..." } else { "正在校验安装包（大小 / SHA-256 / 数字签名）…" },
        "office_verify_size" => if en { "Installer size mismatch (expected {0} bytes, got {1}). Aborting." } else { "安装包大小不符（期望 {0} 字节，实际 {1} 字节），已中止。" },
        "office_verify_hash" => if en { "Installer SHA-256 mismatch (expected {0}…, got {1}…). Aborting — do not trust this download." } else { "安装包 SHA-256 不符（期望 {0}…，实际 {1}…），已中止——请勿信任本次下载。" },
        "office_verify_signer" => if en { "Authenticode check failed ({0}). Aborting." } else { "数字签名校验未通过（{0}），已中止。" },
        "office_step_install" => if en { "Running the silent installer (a UAC prompt will appear)..." } else { "正在静默安装（会弹一次 UAC 提权确认）…" },
        "office_elevate_denied" => if en { "Administrator permission was not granted (the UAC prompt was declined, or Windows never showed it); setup stopped. Each step that needs admin raises its own UAC prompt - the second one usually appears right after the silent install (config merge + service restart) and needs another Yes." } else { "未能获得管理员权限（UAC 弹窗被取消，或系统没能弹出提权确认），安装中止。提醒：流程里每个需要管理员的步骤都会单独弹一次 UAC，第二次通常出现在静默安装结束之后（合并配置 + 重启服务），需要再点一次「是」。" },
        "office_elevate_no_result" => if en { "The elevated script finished without writing back a result — it may not have run at all. Check whether the change actually took effect (e.g. is the folder gone?), then retry or clean up manually." } else { "提权脚本执行完毕但没有写回结果（可能根本没运行）。请先核实改动是否实际生效（例如目标目录是否已被移除），再重试或手动清理。" },
        // 启动前置注册（start_internal → register_pending_office_before_start）的状态行
        "status_office_registering" => if en { "Registering the OnlyOffice plugin before DSH starts (a few seconds)…" } else { "启动 DSH 前先注册 OnlyOffice 插件（几秒钟）…" },
        // 记忆，技能与工具插件的启动前置注册（register_pending_mst_before_start）。
        // 与 office 那条同一时刻、同一理由：在 spawn 之前注册才能「一次重启生效」。
        "status_mst_registering" => if en { "Registering the memory, skills & tools plugins before DSH starts (a few seconds)…" } else { "启动 DSH 前先注册记忆，技能与工具插件（几秒钟）…" },
        "office_install_fail" => if en { "The OnlyOffice installer exited with code {0}." } else { "OnlyOffice 安装器退出码 {0}。" },
        "office_install_verify_fail" => if en { "The installer finished, but no OnlyOffice installation was detected afterwards." } else { "安装器已退出，但没有检测到 OnlyOffice 安装。" },
        "office_step_config" => if en { "Merging Document Server config (JWT + private-IP allowlist) and restarting services... a second UAC prompt will appear - click Yes." } else { "正在合并 Document Server 配置（JWT + 私网放行）并重启服务…（会再弹一次 UAC 授权，要点「是」）" },
        "office_local_json_bad" => if en { "Document Server's local.json is not valid JSON: {0}" } else { "Document Server 的 local.json 不是合法 JSON：{0}" },
        "office_config_fail" => if en { "Failed to apply the Document Server config: {0}" } else { "写入 Document Server 配置失败：{0}" },
        "office_healthcheck_wait" => if en { "Waiting for the Document Server health check (up to {0} s)..." } else { "等待 Document Server 健康检查通过（最多 {0} 秒）…" },
        "office_health_timeout" => if en { "Installed, but the health check did not pass within {0} s. Check the Document Server logs, then retry from the status row." } else { "安装完成，但 {0} 秒内健康检查未通过。请查看 Document Server 日志后从状态行重试。" },
        "office_install_done" => if en { "OnlyOffice {0} installed and healthy at {1}." } else { "OnlyOffice {0} 已安装且健康检查通过（{1}）。" },
        // 前置检查
        "office_already_installed" => if en { "OnlyOffice is already installed ({0}). Uninstall it first, or just use it as-is." } else { "检测到已安装 OnlyOffice（{0}）。请先卸载再重装，或直接使用。" },
        "office_disk_low" => if en { "Only {0} free on the target drive; at least 3 GB is required." } else { "目标盘剩余空间 {0}，不足 3 GB，安装可能中途失败。" },
        "office_disk_probe_fail" => if en { "Could not read free disk space: {0}" } else { "无法读取目标盘剩余空间：{0}" },
        "office_port_busy" => if en { "Port {0} is already occupied; free it and retry." } else { "端口 {0} 已被占用，请释放后重试。" },
        // 插件部署（§3.3 ⑥）
        "office_released" => if en { "[setup] Released the office-bridge plugin code to {0}" } else { "[setup] 已把 office-bridge 插件代码释放到 {0}" },
        "office_bundle_configured" => if en { "[setup] Bridge configured (Document Server {0}, doc service port {1})" } else { "[setup] 已写入插件配置（Document Server {0}，插件文档服务端口 {1}）" },
        "office_registered" => if en { "office-bridge registered into profile \"{0}\". Restart DSH to load the office_* tools." } else { "office-bridge 已注册进 profile「{0}」。重启 DSH 后 AI 即可调用 office_* 工具。" },
        "office_register_fail" => if en { "Could not register office-bridge: {0}. It will be retried the next time DSH starts." } else { "注册 office-bridge 失败：{0}。将在下次进入 DSH 时自动重试。" },
        "office_deferred" => if en { "DSH is running: office-bridge will be registered automatically the next time DSH starts (pending marker set)." } else { "DSH 正在运行：office-bridge 将在下次进入 DSH 时自动注册（已留 pending 标记）。" },
        "office_pack_fail" => if en { "Could not pack the office-bridge bundle: {0}" } else { "打包 office-bridge 失败：{0}" },
        "office_no_dsh" => if en { "No usable dsh command found ({0}); the plugin could not be registered." } else { "找不到可用的 dsh 命令（{0}），无法注册插件。" },
        "office_no_profile" => if en { "Could not detect the DSH profile; the plugin was not removed." } else { "未能探测到 DSH 的 profile，插件未被移除。" },
        "office_bad_profile" => if en { "Invalid profile name: {0}" } else { "profile 名不合法：{0}" },
        "office_write_fail" => if en { "Cannot write {0}: {1}" } else { "无法写入 {0}：{1}" },
        "office_stale_dir_removed" => if en { "Cleaned up the leftover empty office-bridge folder: {0}" } else { "已清理残留的空 office-bridge 目录：{0}" },
        // 卸载（§6）与清扫
        "office_removed" => if en { "office-bridge removed from profile \"{0}\"" } else { "已从 profile「{0}」移除 office-bridge 插件" },
        "office_remove_fail" => if en { "Could not remove office-bridge from profile \"{0}\": {1}" } else { "从 profile「{0}」移除插件失败：{1}" },
        "office_dir_removed" => if en { "Deleted {0}" } else { "已删除 {0}" },
        "office_dir_remove_locked" => if en { "Could not delete {0} ({1}); the files are gone and the empty folder will be cleaned up the next time DSH starts." } else { "无法删除 {0}（{1}）—— 里面的文件已删光，空目录会在下次启动 DSH 时清掉。" },
        "office_dir_remove_fail" => if en { "Could not delete {0}: {1}" } else { "无法删除 {0}：{1}" },
        "office_uninstalled_ds" => if en { "OnlyOffice Document Server uninstalled." } else { "OnlyOffice Document Server 已卸载。" },
        "office_uninstall_fail" => if en { "The OnlyOffice uninstaller exited with {0}." } else { "OnlyOffice 卸载器以 {0} 退出。" },
        "office_uninstall_missing" => if en { "No uninstaller found; the Document Server files were left in place." } else { "没有找到卸载器，Document Server 文件保留原处。" },
        "office_uninstall_skip_ds" => if en { "OnlyOffice was not installed; skipped the uninstaller step." } else { "OnlyOffice 本就未安装，跳过卸载器步骤。" },
        "office_config_reset_fail" => if en { "Could not reset the office settings: {0}" } else { "清理 office 配置字段失败：{0}" },
        "office_uninstall_leftovers_hint" => if en { "The official uninstaller leaves ~33 MB of static files and %ProgramData%\\ONLYOFFICE runtime data. Use \"Clean leftovers\" if you want them gone too." } else { "官方卸载器会留下约 33 MB 静态资源与 %ProgramData%\\ONLYOFFICE 运行数据；需要一并清掉时点「清扫残余」。" },
        "office_cleanup_done" => if en { "Leftovers removed: {0}" } else { "清扫完成：{0}" },
        "office_cleanup_fail" => if en { "Cleanup failed: {0}" } else { "清扫失败：{0}" },
        "office_cleanup_bad_path" => if en { "Refusing to clean a suspicious path: {0}" } else { "路径可疑，拒绝清扫：{0}" },
        // 任务框架（照 setup_py_result_line / setup_py_panicked）
        "setup_office_result_line" => if en { "[setup] Office setup {0}: {1}" } else { "[setup] OnlyOffice 安装任务{0}：{1}" },
        "setup_office_panicked" => if en { "The OnlyOffice setup task terminated abnormally (see desktop.log)." } else { "OnlyOffice 安装任务异常终止（详情见 desktop.log）。" },

        // ---------- 记忆，技能与工具（dsh-tool-search + dsh-memory2skill，mst.rs） ----------
        // 状态行：两个包各有一句短语，合并成一行由后端拼（前端只显示、不拼句子）
        "mst_not_installed" => if en { "not installed" } else { "未安装" },
        "mst_needs_release" => if en { "Registered, but the bundled files were removed; they are re-released automatically the next time DSH starts." } else { "已注册进 profile，但随程序分发的安装包被清掉了，下次进入 DSH 会自动补释放。" },
        "mst_pending_activate" => if en { "written, waiting to be registered" } else { "已写入，待注册" },
        // ⚠ Active 分支的诚实口径（照 office_bridge_registered_pending）：
        // 「写进 profile」≠「DSH 已加载工具」，绝不说「已激活」
        "mst_registered_pending" => if en { "Registered into profile \"{0}\"; the tools appear after DSH restarts." } else { "已注册进 profile「{0}」，进入 DSH 后生效" },
        "mst_active" => if en { "Registered into profile \"{0}\"" } else { "已注册进 profile「{0}」" },
        // 合并状态行的四种主组合 + 逐包点名（部分失败必须点得出是哪一个）
        "mst_msg_both_ready" => if en { "Memory, skills and tools are ready (profile \"{0}\"): restart DSH to load the memory2skill_* and tool_search tools." } else { "记忆，技能与工具已就绪（profile「{0}」）：重启 DSH 后 AI 即可调用 memory2skill_* 与 tool_search 工具。" },
        // 当前运行的 DSH 已在注册之后启动过（判据见 mst_status_blocking）：工具真的在，
        // 不再提重启（用户反馈 2026-11-18：重启后还见「重启后生效」会以为没生效）
        "mst_msg_both_ready_live" => if en { "Memory, skills and tools are ready (profile \"{0}\"): the memory2skill_* and tool_search tools are callable." } else { "记忆，技能与工具已就绪（profile「{0}」）：可调用 memory2skill_* 与 tool_search 工具。" },
        "mst_msg_pending_activate" => if en { "Written to profile \"{0}\"; it takes effect the next time DSH starts." } else { "已写入（profile「{0}」），进入 DSH 后生效。" },
        "mst_msg_tool_only" => if en { "Tool search ready (profile \"{0}\"); the memory & skills layer is not installed." } else { "工具层已就绪（profile「{0}」）；记忆与技能层未安装。" },
        "mst_msg_memory_only" => if en { "Memory layer ready; the tool-search layer is not installed (profile \"{0}\")." } else { "记忆层已就绪；工具层未安装（profile「{0}」）。" },
        "mst_msg_none" => if en { "Not installed" } else { "未安装" },
        // 异常 / 部分失败的兜底行：按包名各说一句（{0}{2} 是包名，{1}{3} 是各自状态）
        "mst_msg_each" => if en { "{0}: {1}; {2}: {3}" } else { "{0}：{1}；{2}：{3}" },
        // 安装 / 卸载 / 自愈的过程文案
        "mst_released" => if en { "[setup] Released the plugin packages to {0}" } else { "[setup] 已把安装包（dsh-tool-search / dsh-memory2skill）释放到 {0}" },
        "mst_registered" => if en { "[setup] {0} registered into profile \"{1}\"" } else { "[setup] {0} 已注册进 profile「{1}」" },
        "mst_register_fail" => if en { "[setup] Failed to register {0}: {1}. It will be retried the next time DSH starts." } else { "[setup] 注册 {0} 失败：{1}。将在下次进入 DSH 时自动重试。" },
        "mst_deferred" => if en { "DSH is running: both plugins were written and will be registered automatically the next time DSH starts (profile \"{0}\")." } else { "DSH 正在运行：已写入，两个插件将在下次进入 DSH 时自动注册（profile「{0}」）。" },
        "mst_install_done" => if en { "Memory, skills and tools installed (profile \"{0}\"). Restart DSH to load the tools." } else { "记忆，技能与工具已装好（profile「{0}」）。重启 DSH 后 AI 即可调用。" },
        "mst_activate_done" => if en { "[mst] Registered on DSH entry: {0} (profile \"{1}\")" } else { "[mst] 进入 DSH 时补注册完成：{0}（profile「{1}」）" },
        "mst_removed" => if en { "{0} removed from profile \"{1}\"" } else { "已从 profile「{1}」移除 {0}" },
        "mst_remove_fail" => if en { "Could not remove {0} from profile \"{1}\": {2}" } else { "从 profile「{1}」移除 {0} 失败：{2}" },
        "mst_no_profile" => if en { "Could not detect the DSH profile; neither plugin was removed." } else { "未能探测到 DSH 的 profile，两个插件都未被移除。" },
        "mst_dir_removed" => if en { "Deleted {0}" } else { "已删除 {0}" },
        "mst_dir_remove_locked" => if en { "Could not delete {0} ({1}); the empty folder will be cleaned up the next time DSH starts." } else { "无法删除 {0}（{1}）—— 空目录会在下次启动 DSH 时清掉。" },
        "mst_dir_remove_fail" => if en { "Could not delete {0}: {1}" } else { "无法删除 {0}：{1}" },
        // 目录被占住时补删 tgz 的结果行：留着 tgz = 留着「下次进入 DSH 把刚卸载的插件装回来」的开关
        "mst_files_removed_after_lock" => if en { "The folder itself is locked, but the packages inside were deleted ({0}) — the auto-activation will not reinstall them; the empty folder is cleaned up on the next DSH start." } else { "{0} 目录本身被占用删不掉，但里面的安装包已删光 —— 自愈链不会再把它们装回来；空目录会在下次进入 DSH 时清掉。" },
        "mst_stale_dir_removed" => if en { "Cleaned up the leftover empty mst-bundle folder: {0}" } else { "已清理残留的空 mst-bundle 目录：{0}" },
        "mst_write_fail" => if en { "Cannot write {0}: {1}" } else { "无法写入 {0}：{1}" },
        "mst_bad_profile" => if en { "Invalid profile name: {0}" } else { "profile 名不合法：{0}" },
        "mst_no_dsh" => if en { "No usable dsh command found ({0}); the plugins could not be registered." } else { "找不到可用的 dsh 命令（{0}），无法注册插件。" },
        "mst_missing_tgz" => if en { "The packaged file is missing: {0}" } else { "随程序分发的安装包文件缺失：{0}" },
        "mst_unknown_pkg" => if en { "Unknown plugin package: {0}" } else { "未知的插件包名：{0}" },
        "setup_mst_result_line" => if en { "[setup] Memory/skills/tools task {0}: {1}" } else { "[setup] 记忆，技能与工具安装任务{0}：{1}" },
        "setup_mst_panicked" => if en { "The memory/skills/tools task terminated abnormally (see desktop.log)." } else { "记忆，技能与工具安装任务异常终止（详情见 desktop.log）。" },

        // ---------- 安全模式（独立纯净家目录 %USERPROFILE%\.dsh-safe，端口 3081） ----------
        // 门禁 / 预检
        "err_safe_busy" => if en { "A safe-mode task is already running; please wait" } else { "已有安全模式任务正在进行，请等待完成" },
        "err_safe_already" => if en { "Already in safe mode" } else { "当前已处于安全模式" },
        "err_safe_not_active" => if en { "Not in safe mode" } else { "当前不在安全模式" },
        "err_safe_updating" => if en { "Cannot enter safe mode while DSH is being updated" } else { "DSH 正在更新，无法进入安全模式" },
        "err_safe_active_op" => if en { "This action is unavailable in safe mode; exit safe mode first" } else { "安全模式下无法执行该操作；请先退出安全模式" },
        "err_safe_port_busy" => if en { "Safe-mode port {0} is occupied; cannot enter safe mode. Free the port (a leftover process?) and retry" } else { "安全模式端口 {0} 已被占用，无法进入安全模式。请先释放该端口（可能有残留进程）后重试" },
        "err_safe_daily_busy" => if en { "The daily instance did not fully exit: port {0} is still occupied, so safe mode was NOT entered. Check Task Manager, then retry" } else { "日常实例未能完全退出：端口 {0} 仍被占用，已取消进入安全模式。请在任务管理器中确认后重试" },
        "err_safe_home" => if en { "Cannot determine the safe-mode home directory (USERPROFILE / HOME environment variable is missing)" } else { "无法确定安全模式家目录（缺少 USERPROFILE / HOME 环境变量）" },
        "err_safe_archive" => if en { "Failed to archive the old safe-mode home {0} → {1}: {2}. Entry aborted (baseline not reset); retry, or turn off \"Reset the safe-mode baseline on entry\" in Preferences" } else { "归档旧安全模式家目录失败：{0} → {1}：{2}。基线未完成重置，已取消进入；可重试，或在「首选项」中关闭「进入安全模式时重置基线」" },
        "err_safe_mkdir" => if en { "Cannot create the safe-mode home {0}: {1}" } else { "无法创建安全模式家目录 {0}：{1}" },
        // 过程日志（[safe] 前缀，与 [launcher]/[update]/[setup] 同一风格）
        "log_safe_precheck_stop" => if en { "[safe] Pre-check: stopping the daily DSH instance (including its child processes)..." } else { "[safe] 预检：正在停止日常模式 DSH 实例（含其子进程）…" },
        "log_safe_precheck_ok" => if en { "[safe] Pre-check passed: the daily instance has exited, port {0} is free; safe-mode port {1} is free" } else { "[safe] 预检通过：日常实例已完全退出、端口 {0} 空闲；安全模式端口 {1} 空闲" },
        "log_safe_archive" => if en { "[safe] Baseline reset: the old safe environment was archived to {0} (never deleted); rebuilding a pristine home" } else { "[safe] 基线重置：旧安全环境已归档为 {0}（不会删除），正在重建纯净家目录" },
        "log_safe_reset_off" => if en { "[safe] Baseline reset is OFF: reusing the existing {0} (the credential file is still overwritten with the current one)" } else { "[safe] 基线重置已关闭：沿用现有 {0}（凭据文件仍会覆盖为当前有效版本）" },
        "log_safe_cred_borrowed" => if en { "[safe] Borrowed the daily-mode API credential file into the safe home (overwritten with the current copy; the content is never logged nor sent to the UI)" } else { "[safe] 已从日常家目录借用 API 凭据文件（覆盖为当前有效版本；其内容不写入任何日志、不发给前端）" },
        "log_safe_cred_skip" => if en { "[safe] Credentials not borrowed ({0}); DSH will run its own first-run flow inside safe mode" } else { "[safe] 未借用凭据（{0}）；安全模式将由 DSH 走自己的首跑流程" },
        "log_safe_start_cmd" => if en { "[safe] Command: \"{0}\" web --port {1} --no-open (cwd: {2}, DSH_HOME: {3}, DSH_DAILY_HOME: {4}, PID: {5}; output goes to desktop.log only — the safe home keeps its factory baseline)" } else { "[safe] 启动命令: \"{0}\" web --port {1} --no-open（进程工作目录: {2}，DSH_HOME: {3}，DSH_DAILY_HOME: {4}，PID: {5}；输出仅写入 desktop.log，保持安全家目录原厂基线）" },
        "log_safe_entered" => if en { "[safe] Entered safe mode: home {0}, port {1}. Daily home (left untouched): {2}" } else { "[safe] 已进入安全模式：家目录 {0}，端口 {1}。日常家目录（未做任何修改）：{2}" },
        "log_safe_enter_fail" => if en { "[safe] Failed to enter safe mode: {0}" } else { "[safe] 进入安全模式失败：{0}" },
        "log_safe_exit_restart" => if en { "[safe] Exiting safe mode: stopping the safe instance and restarting the daily DSH through the normal path..." } else { "[safe] 正在退出安全模式：停止安全实例，并按日常模式既有路径重新启动…" },
        "log_safe_stopped" => if en { "[safe] Safe-mode DSH stopped." } else { "[safe] 安全模式 DSH 已停止。" },
        "log_safe_restart_fail" => if en { "[safe] Failed to restart the daily instance after exiting safe mode: {0}" } else { "[safe] 退出安全模式后重启日常实例失败：{0}" },
        // 修复验证闭环
        "log_safe_verify_start" => if en { "[safe] Repair verification: waiting up to {0} s for the daily instance to become ready..." } else { "[safe] 修复验证：等待日常实例就绪（最长 {0} 秒）…" },
        "log_safe_verify_ok" => if en { "[safe] Repair verification passed: the daily instance is ready." } else { "[safe] 修复验证通过：日常实例已就绪。" },
        "log_safe_verify_fail" => if en { "[safe] The daily instance was not ready within {0} s — the repair may not have succeeded." } else { "[safe] 日常实例在 {0} 秒内未就绪——修复可能未成功。" },
        "log_safe_verify_skip" => if en { "[safe] Repair verification is disabled (safe_verify_secs = 0)." } else { "[safe] 修复验证已关闭（safe_verify_secs = 0）。" },
        "msg_safe_verify_fail" => if en { "The daily instance was not ready within {0} s — the repair may not have succeeded." } else { "日常实例在 {0} 秒内未能就绪，修复可能未成功。" },
        // 窗口标题前缀（安全模式的视觉区分之一）
        "safe_title_prefix" => if en { "[Safe Mode] " } else { "[安全模式] " },
        // 凭据借用结果（写入 SafeReport.credential_message，前端横幅原样显示）
        "safe_cred_msg_borrowed" => if en { "The API credential file was borrowed automatically from the daily home (.credentials.yaml copied into the safe home; its content never leaves this app)." } else { "已自动借用日常模式的 API 凭据文件（.credentials.yaml 已拷入安全家目录；其内容不会离开本程序）。" },
        "safe_cred_msg_missing" => if en { "No credential file was found in the daily home ({0}); safe mode runs DSH's first-run flow — configure the API key in the page if needed." } else { "未找到日常模式的凭据文件（{0}）；安全模式将由 DSH 走首跑流程，如需使用请在页面内配置 API 密钥。" },
        "safe_cred_msg_empty" => if en { "The daily credential file is empty ({0}) and was NOT borrowed; safe mode runs DSH's first-run flow." } else { "日常模式的凭据文件为空（{0}），未借用；安全模式将由 DSH 走首跑流程。" },
        "safe_cred_msg_failed" => if en { "Credential borrowing failed: {0}. Entry was not blocked — handle it manually inside safe mode if needed." } else { "凭据借用失败：{0}。进入未被阻断——如有需要请在安全模式内手动处理。" },
        "safe_cred_too_large" => if en { "the credential file is implausibly large ({0} bytes), so it was not copied" } else { "凭据文件体积异常（{0} 字节），未拷贝" },
        // 窗口布局记忆（window_state.rs）：进入安全模式时冻结日常布局，退出时恢复
        "log_safe_layout_frozen" => if en { "[safe] Window layout: the daily layout was saved and locked, and the window was reset to the default size/position from tauri.conf.json (window changes inside safe mode are never written to disk)" } else { "[safe] 窗口布局：日常布局已保存并冻结，窗口重置为 tauri.conf.json 的默认大小与位置（安全模式期间的窗口变化不会写入磁盘）" },
        "log_safe_layout_restored" => if en { "[safe] Window layout: restoring the daily window layout..." } else { "[safe] 窗口布局：正在恢复日常模式的窗口布局…" },

        // ---------- 工具链模块（toolchain.rs；方案 plans/toolchain-module-plan.md） ----------
        // 系统工具探测：Broken 必须说清「哪个环节坏了」，不能给一句笼统的「未检测到」
        // （方案 §3.2：装了 VS ≠ link.exe 可用）。
        "tool_msvc_broken_no_toolset" => if en { "Visual Studio installation found ({0}), but VC\\Tools\\MSVC contains no MSVC toolset directory — Rust programs cannot be linked. Open Visual Studio Installer and add the \"Desktop development with C++\" workload." } else { "检测到 Visual Studio 安装（{0}），但 VC\\Tools\\MSVC 下没有任何 MSVC 工具集目录 —— Rust 程序无法链接。请在 Visual Studio Installer 中补装「使用 C++ 的桌面开发」工作负载。" },
        "tool_msvc_broken_incomplete" => if en { "Visual Studio installation found ({0}), but these MSVC toolset directories are incomplete (missing bin\\{2}\\{3}\\link.exe): {1}. This is usually left by an interrupted VS upgrade; repair or reinstall the C++ toolset in Visual Studio Installer." } else { "检测到 Visual Studio 安装（{0}），但以下 MSVC 工具集目录不完整（缺少 bin\\{2}\\{3}\\link.exe）：{1}。这通常是 VS 升级中断留下的空壳，请在 Visual Studio Installer 中修复或重装 C++ 工具集。" },
        "tool_rust_broken_no_rustc" => if en { "cargo.exe is on PATH but rustc.exe is not — the Rust toolchain is incomplete. Reinstall Rust via rustup (https://rustup.rs)." } else { "PATH 上有 cargo.exe 但没有 rustc.exe —— Rust 工具链不完整。请通过 rustup（https://rustup.rs）重装 Rust。" },
        // 精确版本的下限校验（resolve::check_min）：拒绝时要能回答"谁要求的、多少"
        "tool_min_rejected" => if en { "Rejected: {0} version {1} is below the required minimum {2}." } else { "已拒绝：{0} 版本 {1} 低于要求的下限 {2}。" },
        "tool_probe_too_old" => if en { "Version {0} is below the configured minimum." } else { "版本 {0} 低于配置要求的下限。" },
        // 系统里装了某个受管工具、但这次不采用它时的**如实说明**（不再谎报"未检测到"）
        "tool_sys_reuse_disabled" => if en { "Installed on this system ({0}), but \"reuse system tools\" is turned off — install it into the managed directory to use it from this app." } else { "本机已安装（{0}），但「复用系统工具」是关闭的 —— 要由本程序使用，请安装到受管目录。" },
        "tool_sys_version_mismatch" => if en { "Installed on this system ({0}), but the configured exact version is {1} — install the managed copy to match it." } else { "本机已安装（{0}），但配置指定的精确版本是 {1} —— 需要安装受管副本以匹配。" },
        // spawn 改造（方案 §4.2）：每次 spawn 把实际 PATH 写进 desktop.log，便于诊断 PATH 构造问题
        "log_spawn_path" => if en { "[launcher] spawn PATH: {0}" } else { "[launcher] spawn PATH: {0}" },
        // update_dsh 完成后的约束重读（方案 §1.1b 最关键触发点）
        "log_update_constraint_ok" => if en { "[update] Upstream constraints re-read after the update: Node.js >= {0} (source: {1}); the current Node.js satisfies it." } else { "[update] 更新完成，已重读上游约束：Node.js >= {0}（来源：{1}）；当前 Node.js 满足要求。" },
        "log_update_node_below_new_min" => if en { "[update] WARNING: the updated package requires Node.js >= {1} (source: {2}), but the current Node.js is {0}. DSH may fail to start on this version — upgrade Node.js to the current LTS, then restart DSH." } else { "[update] 警告：更新后的包要求 Node.js >= {1}（来源：{2}），但当前 Node.js 是 {0}。这个版本上 DSH 可能启动失败 —— 请升级 Node.js 到当前 LTS 后重启 DSH。" },
        "log_update_constraint_unknown" => if en { "[update] Upstream constraints re-read after the update: Node.js >= {0}; the current Node.js version string could not be read, so the minimum check was skipped (DSH itself will report runtime problems)." } else { "[update] 更新完成，已重读上游约束：Node.js >= {0}；当前 Node.js 版本号读不到，已跳过下限比对（若有问题将由 DSH 自己报运行错误）。" },
        "log_update_constraint_unlocated" => if en { "[update] Could not locate the installed DSH package ({0}) after the update; constraints fall back to the built-in minimums." } else { "[update] 更新后未能定位到已安装的 DSH 包（{0}），约束沿用内置兜底下限。" },
        // 受管工具没有外部安装指引（处置是"用引导向导装"），toolchain_open_guide 对它们报这句
        "tool_guide_unavailable" => if en { "This tool is managed by the setup wizard — use the first-run wizard or the Install/Uninstall panel to install it." } else { "该工具由引导向导管理 —— 请用首装向导或「安装/卸载」面板安装。" },

        // ---------- 受管安装（toolchain/managed.rs，方案 §1.1 / §5A.4） ----------
        // 文案纪律：SHA-256 校验**不是签名**，所以这里只说「哈希校验」，不说「验签」。
        "tool_dl_not_https" => if en { "Refused a non-HTTPS {0} address: {1}. Downloads must use HTTPS (a plain-HTTP channel could hand you an older but correctly-hashed file)." } else { "拒绝非 HTTPS 的{0}地址：{1}。下载必须走 HTTPS（明文通道可能让你拿到「旧的但哈希正确」的版本）。" },
        "tool_dl_hash_mismatch" => if en { "SHA-256 mismatch for {0}: expected {1}, got {2}. The download was deleted and nothing was installed. This can be a corrupted transfer or a tampered mirror." } else { "{0} 的 SHA-256 不符：期望 {1}，实际 {2}。下载物已删除，本次没有安装任何东西。可能是传输损坏或镜像被篡改。" },
        "tool_dl_downgrade" => if en { "Refused to install {0} {1}: the installed version {2} is newer. Downgrades are never automatic — uninstall the current one first if you really need an older version." } else { "拒绝安装 {0} {1}：已安装的版本 {2} 更新。本程序不会自动降级 —— 确需旧版本请先卸载当前的。" },
        "tool_dl_start" => if en { "Downloading {0} from {1}…" } else { "正在下载 {0}：{1}…" },
        "tool_dl_too_large" => if en { "The downloaded file is {0} bytes, above the {1}-byte safety limit; it was deleted." } else { "下载物体积 {0} 字节，超过 {1} 字节的安全上限，已删除。" },
        "tool_fetch_digest" => if en { "Fetching the official SHA-256 checksum list (trust anchor)…" } else { "正在获取官方 SHA-256 校验清单（信任锚）…" },
        "tool_hash_ok" => if en { "SHA-256 verified for {0} (checksum match is not a signature — it detects mirror tampering and corruption, not a compromised upstream account)." } else { "{0} 的 SHA-256 校验通过（哈希相等不等于签名验证 —— 它能发现镜像篡改与传输损坏，但不能防上游账号被攻陷）。" },
        "tool_zip_empty" => if en { "The archive contains no members; refusing to install." } else { "归档里没有任何成员，拒绝安装。" },
        "tool_zip_too_many" => if en { "The archive has {0} members, above the {1} safety limit; refusing to install (possible decompression bomb)." } else { "归档成员数 {0} 超过安全上限 {1}，拒绝安装（可能是解压炸弹）。" },
        "tool_zip_empty_member" => if en { "The archive contains an empty member name; refusing to install." } else { "归档里有空成员名，拒绝安装。" },
        "tool_zip_absolute" => if en { "The archive contains an absolute path ({0}); refusing to install (zip-slip)." } else { "归档里含绝对路径（{0}），拒绝安装（zip-slip）。" },
        "tool_zip_traversal" => if en { "The archive contains a path traversal ({0}); refusing to install (zip-slip)." } else { "归档里含路径穿越（{0}），拒绝安装（zip-slip）。" },
        "tool_zip_duplicate" => if en { "The archive contains a duplicate entry ({0}); refusing to install." } else { "归档里含重复条目（{0}），拒绝安装。" },
        "tool_zip_symlink" => if en { "The archive would create a symbolic link ({0}); refusing to install (a link can point anywhere)." } else { "归档会创建符号链接（{0}），拒绝安装（链接可指向任意位置）。" },
        "tool_zip_list_fail" => if en { "Could not list the archive members: {0}" } else { "无法列出归档成员：{0}" },
        "tool_unzip_fail" => if en { "Extraction failed: {0}" } else { "解压失败：{0}" },
        "tool_no_tar" => if en { "tar.exe was not found in System32 — it ships with Windows 10 1803 and later. Extraction is unavailable." } else { "System32 下没有 tar.exe —— 它随 Windows 10 1803 及以后版本自带。无法解压。" },
        "tool_bad_version" => if en { "Invalid version string: \"{0}\" (expected at least two numeric parts, e.g. 24.22.0)." } else { "版本号非法：\"{0}\"（应至少两段纯数字，如 24.22.0）。" },
        "tool_bad_target" => if en { "Invalid install target: {0}" } else { "安装目标非法：{0}" },
        "tool_mkdir_fail" => if en { "Could not create directory {0}: {1}" } else { "无法创建目录 {0}：{1}" },
        "tool_key_missing" => if en { "After extraction, {0} is missing in {1} — the archive layout is not what was expected." } else { "解压后 {1} 里没有 {0} —— 归档布局与预期不符。" },
        "tool_selftest_fail" => if en { "The freshly unpacked {0} did not run (--version failed); the installation was discarded." } else { "刚解开的 {0} 跑不起来（--version 失败），已丢弃这次安装。" },
        "tool_version_mismatch" => if en { "Version mismatch: wanted {0}, but the extracted binary reports {1}; the installation was discarded." } else { "版本不符：要装 {0}，但解出来的程序报 {1}；已丢弃这次安装。" },
        "tool_commit_fail" => if en { "Could not move {0} into place at {1}: {2}" } else { "无法把 {0} 移动到 {1}：{2}" },
        "tool_extracting" => if en { "Extracting…" } else { "正在解压…" },
        "tool_curl_fallback" => if en { "curl download failed ({0}); falling back to PowerShell…" } else { "curl 下载失败（{0}），改用 PowerShell 回退…" },
        "tool_version_resolve_fail" => if en { "Could not resolve the current version to install for {0}: {1}" } else { "无法解析 {0} 要安装的当前版本：{1}" },
        "tool_node_resolved" => if en { "Node.js version to install: {0}" } else { "将安装的 Node.js 版本：{0}" },
        "tool_manifest_fetch" => if en { "Fetching the download manifest: {0}" } else { "正在获取下载清单：{0}" },
        "tool_manifest_invalid" => if en { "The download manifest is not valid JSON: {0}" } else { "下载清单不是合法 JSON：{0}" },
        "tool_manifest_not_array" => if en { "The download manifest has an unexpected shape (expected a release list)." } else { "下载清单结构异常（应为发布列表）。" },
        "tool_manifest_no_url" => if en { "A manifest entry has no download URL; refusing to install." } else { "清单条目没有下载地址，拒绝安装。" },
        "tool_manifest_no_digest" => if en { "The manifest has no SHA-256 digest for {0}; refusing to install without a checksum." } else { "清单里没有 {0} 的 SHA-256 摘要；没有校验值就不安装。" },
        "tool_manifest_bad_digest" => if en { "Unexpected digest format in the manifest: {0} (expected sha256:<64 hex>); refusing to install." } else { "清单里的摘要格式异常：{0}（应为 sha256:<64 位十六进制>）；拒绝安装。" },
        "tool_python_asset_missing" => if en { "No python-build-standalone package found for Python {0} (x86_64-pc-windows-msvc, install_only). Pick a version that exists in the project's releases." } else { "没有找到 Python {0} 的 python-build-standalone 包（x86_64-pc-windows-msvc、install_only）。请选一个该项目确实发布过的版本。" },
        "tool_python_resolved" => if en { "Python package to install: {0}" } else { "将安装的 Python 包：{0}" },
        "tool_no_npm" => if en { "npm.cmd was not found, so pnpm / DSH cannot be installed into the managed directory. Install Node.js first." } else { "未找到 npm.cmd，无法把 pnpm / DSH 装进受管目录。请先安装 Node.js。" },
        "tool_npm_install" => if en { "Running npm install -g {0} into the managed directory…" } else { "正在把 {0} 安装到受管目录（npm install -g）…" },
        "tool_npm_fail" => if en { "npm install -g {0} failed (exit code {1}); the partial directory was removed." } else { "npm install -g {0} 失败（退出码 {1}）；已删除不完整的目标目录。" },
        "tool_npm_timeout" => if en { "Timed out installing {0} (15 minutes); the partial directory was removed." } else { "安装 {0} 超时（15 分钟）；已删除不完整的目标目录。" },
        "tool_npm_spawn_fail" => if en { "Could not start npm: {0}" } else { "无法启动 npm：{0}" },
        "tool_npm_mismatch" => if en { "npm reported success for {0}, but no command shim appeared in {1}. The installation was discarded — npm may have been redirected by an environment variable or a project-level .npmrc." } else { "npm 报告 {0} 安装成功，但 {1} 里没有出现命令 shim。已丢弃这次安装 —— npm 可能被环境变量或项目级 .npmrc 重定向了。" },
        "tool_installed_at" => if en { "{0} installed at {1}" } else { "{0} 已安装到 {1}" },
        "tool_probe_missing_row" => if en { "not found" } else { "未检测到" },
        "tool_switch_managed_ok" => if en { "DSH now starts from the managed copy: {0}" } else { "DSH 已切换为受管副本启动：{0}" },
        "tool_switch_managed_fail" => if en { "Could not switch DSH to the managed copy: {0}" } else { "无法把 DSH 切换到受管副本：{0}" },
        "tool_no_managed_dsh" => if en { "No managed DSH copy is installed yet — install it in the toolchain section first." } else { "受管目录里还没有 DSH 副本 —— 请先在工具链一节安装。" },
        "tool_busy" => if en { "A toolchain task is already running; please wait for it to finish." } else { "已有工具链任务在跑，请等它结束。" },
        "tool_probe_not_installable" => if en { "{0} is a shared system component: this app only detects it and never installs it. Use the official install guide instead (WinGet / the vendor's installer)." } else { "{0} 是系统共享组件：本程序只检测、不代装。请走官方安装指引（WinGet / 厂商安装包）。" },
        "tool_probe_not_uninstallable" => if en { "{0} is a shared system component and is never uninstalled by this app (other programs may depend on it). Remove it from Settings > Apps if you really need to." } else { "{0} 是系统共享组件，本程序绝不卸载它（其它程序可能依赖它）。确需移除请到「设置 > 应用」里操作。" },
        "tool_uninstall_ok" => if en { "Uninstalled the managed copy of {0} ({1}). The system installation, if any, was not touched." } else { "已卸载 {0} 的受管副本（{1}）。系统里的那份（如果有）未受影响。" },
        "tool_uninstall_none" => if en { "No managed copy of {0} was installed." } else { "{0} 没有可卸载的受管副本。" },
        "tool_install_start" => if en { "Installing {0} {1} into the managed directory…" } else { "正在把 {0} {1} 安装到受管目录…" },
        "tool_python_version_required" => if en { "Python has no auto-resolvable \"current release\" — set an exact version in toolchain.json (managed.python), e.g. 3.14.7, then retry." } else { "Python 没有可自动解析的「当前版本」—— 请在 toolchain.json 的 managed.python 里写一个精确版本（如 3.14.7）后重试。" },
        "tool_switch_only_dsh" => if en { "Only DSH can be switched to its managed copy (the other tools are chosen by resolve(), not by a config path)." } else { "只有 DSH 需要「切到受管副本」（其它工具由 resolve() 统一选择，不靠配置路径）。" },

        // 未知 key：返回静态标记（正常路径不会命中；出现即说明 key 拼写有遗漏）
        _ => "[i18n-key-missing]",
    }
}

/// 渲染模板：按位置替换 {0} {1} ...（参数可为任意 Display 类型）
pub fn fmt(key: &str, args: &[&dyn std::fmt::Display]) -> String {
    let mut s = t(key).to_string();
    for (i, a) in args.iter().enumerate() {
        s = s.replace(&format!("{{{}}}", i), &a.to_string());
    }
    s
}
