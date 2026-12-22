//! Profile 的**发现、判定与切换**。
//!
//! 边界说清楚：
//!   - `validate_boot_name` 判断「能不能作为 `dsh <name>` 的第一段」（能不能**启动**）；
//!     「能不能**新建/删除**」有更严的规则（拒内置模板名、拒大写），那部分留在 P4。
//!   - `list` / `switch_profile` 碰文件系统与 `AppHandle`，其余仍是纯函数。
//!   - **不要**在这里放 `launch_args_for`（构造 argv 是 `process.rs` 的职责，理由见该函数
//!     注释：`scripts/check-spawn-recursion.js` 按调用图找环，本模块不参与 argv 构造）。

use serde::Serialize;
use tauri::AppHandle;

use crate::{i18n, process};

/// 名字不能作为启动名的原因。按判据顺序即报错优先级。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NameError {
    /// 空或全空白
    Empty,
    /// 超过 `MAX_LEN`
    TooLong,
    /// 含路径分隔符、是 `.` / `..`、或 `node_modules`
    PathLike,
    /// `desktop`（CLI 保留给 Electron 应用）
    Reserved,
    /// 出现 `[A-Za-z0-9_-]` 之外的字符
    BadChar,
}

impl std::fmt::Display for NameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let tag = match self {
            NameError::Empty => "empty",
            NameError::TooLong => "too long",
            NameError::PathLike => "looks like a path",
            NameError::Reserved => "reserved name",
            NameError::BadChar => "illegal characters",
        };
        write!(f, "{tag}")
    }
}

/// 名字的实用上限。DSH 自己对 profile 名没有长度限制，这个值只为菜单显示与日志阅读
/// 好读，不是协议约束。
pub const MAX_LEN: usize = 64;

/// 能否作为 `dsh <name>` 的启动名。判据顺序即报错优先级：
/// 空 → 过长 → 像路径 → 保留名 → 非法字符。
///
/// **大写是允许的**：Windows 文件系统不分大小写，`ByDev` 确实能被 `dsh` 启动，
/// 拒绝它只会把用户的合法 profile 挡在门外。但与保留名的比较必须大小写不敏感
/// —— CLI 的 `rejectElectronProfile` 用的是 `toLowerCase()`，实测 `Desktop` / `DESKTOP`
/// 同样被拒。
///
/// `node_modules` 归 `PathLike` 而不是 `BadChar`：DSH 的 `resolveProfileDir` 对它是
/// 硬拒绝（理由是 Node 的依赖查找会顺着这个目录走），归类要和它的语义对齐。
/// 中文/空格/分号等一律 `BadChar` —— 这个名字要进 argv 与日志。
pub fn validate_boot_name(name: &str) -> Result<(), NameError> {
    if name.trim().is_empty() {
        return Err(NameError::Empty);
    }
    if name.chars().count() > MAX_LEN {
        return Err(NameError::TooLong);
    }
    if name.contains('/')
        || name.contains('\\')
        || name == "."
        || name == ".."
        || name.eq_ignore_ascii_case("node_modules")
    {
        return Err(NameError::PathLike);
    }
    if name.eq_ignore_ascii_case("desktop") {
        return Err(NameError::Reserved);
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(NameError::BadChar);
    }
    Ok(())
}

/// 新建时的额外拒因。启动名允许的，这里不一定允许。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewNameError {
    /// 继承自 `validate_boot_name` 的全部拒因
    Boot(NameError),
    /// 内置模板名（`web`/`headless`/`acp`/`sdk`/`sdk-minimal`）—— DSH 拒绝把它当新建目标
    ShippedTemplate,
    /// 生态保留名（`backup`/`rescue`/`reserve`/`dsh-tui`）—— 灾备/救援/独立运行时/TUI
    /// 实例占用的名字（`dsh-profile-lab` 的 guards.js 把这一组和内置模板一起硬拒）
    EcosystemReserved,
    /// 含大写字母 —— Windows 文件系统不分大小写，`MyDev` 与 `mydev` 是同一个目录，
    /// 列表里却会出现两条
    Uppercase,
}

impl std::fmt::Display for NewNameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let tag = match self {
            NewNameError::Boot(e) => return write!(f, "boot {e}"),
            NewNameError::ShippedTemplate => "shipped template name",
            NewNameError::EcosystemReserved => "reserved name",
            NewNameError::Uppercase => "uppercase",
        };
        write!(f, "{tag}")
    }
}

/// DSH 自带的五个内置模板名。它们**能启动、能切换**，但 DSH 拒绝作为新建目标
/// （`initializeProfileFromDefault` 报 `names shipped profile … cannot be a custom profile target`）。
pub const SHIPPED_TEMPLATES: [&str; 5] =
    ["web", "headless", "acp", "sdk", "sdk-minimal"];

/// 生态保留名：灾备 / 救援 / 独立运行时 / TUI 实例占用。
/// 我们**只限制新建与归档**，启动校验放行（真有这些 profile 也该能切过去）。
pub const ECOSYSTEM_RESERVED: [&str; 4] = ["backup", "rescue", "reserve", "dsh-tui"];

/// 新建用的严格名校验。比 `validate_boot_name` 多三条拒因，每条对应一个真实的坑。
///
/// 判据顺序：`validate_boot_name` → 内置模板名 → 生态保留名 → 大写。
///
/// 为什么把「内置模板名」排在「大写」之前：用户输入 `Web` 时，最要紧的事实是
/// 「这是内置模板、根本不能当新建目标」——只告诉他「必须小写」会让他改成 `web`
/// 再撞一次墙。同理 `Backup` 该先报保留名。
pub fn validate_new_name(name: &str) -> Result<(), NewNameError> {
    validate_boot_name(name).map_err(NewNameError::Boot)?;
    if SHIPPED_TEMPLATES.iter().any(|t| name.eq_ignore_ascii_case(t)) {
        return Err(NewNameError::ShippedTemplate);
    }
    if ECOSYSTEM_RESERVED.iter().any(|t| name.eq_ignore_ascii_case(t)) {
        return Err(NewNameError::EcosystemReserved);
    }
    if name.chars().any(|c| c.is_ascii_uppercase()) {
        return Err(NewNameError::Uppercase);
    }
    Ok(())
}

/// 这个 profile 名能不能归档（P4 的「归档」按钮判据，与 `archive_profile` 的闸门同源）。
///
/// 内置模板不能归档：`web` 是 DSH 的默认 profile，归档它之后 DSH 会自己重建一个空的，
/// 用户的所有 web 插件看起来就"没了"。当前 profile 也不能归档（配置会指向不存在的目录）。
pub fn can_archive_name(name: &str, active: &str) -> bool {
    !SHIPPED_TEMPLATES.iter().any(|t| name.eq_ignore_ascii_case(t)) && name != active
}

/// 归档目标路径：`.archived-<name>-<ts>`，同名时追加 `-2`、`-3`……
///
/// 抽成纯函数（`exists` 由调用方注入）是为了能单测撞名逻辑 —— 同一秒内点两次归档
/// 是真实会发生的（第一次失败后立刻重试）。
pub(crate) fn archive_path_for(
    profiles_dir: &std::path::Path,
    name: &str,
    ts: &str,
    exists: impl Fn(&std::path::Path) -> bool,
) -> std::path::PathBuf {
    let first = profiles_dir.join(format!(".archived-{name}-{ts}"));
    if !exists(&first) {
        return first;
    }
    let mut n = 2u32;
    loop {
        let candidate = profiles_dir.join(format!(".archived-{name}-{ts}-{n}"));
        if !exists(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// 能出页面的 app bundle。
const WEB_APP: &str = "@deepseek-ai/dsh-web-app";
/// 其余四个 app bundle（`dsh-official-bundles` 的 `PROFILE_TEMPLATES` 里除 web 外的全部）。
/// 命中任意一个就说明这个 profile 的 app 不是 web —— 切过去必然 `wait_ready` 超时。
const OTHER_APPS: [&str; 4] = [
    "@deepseek-ai/dsh-headless",
    "@deepseek-ai/dsh-acp-app",
    "@deepseek-ai/dsh-sdk-app",
    "@deepseek-ai/dsh-sdk-minimal",
];

/// 这个 profile 能不能作为日常 profile 启动（起得出 HTTP 服务、壳能内嵌页面）。
///
/// **不能只查「有 web-app」**：`dsh-profile-lab` 的实测结论是「一个 profile 只能有一个
/// app」——往 headless 型 profile 里补 `@deepseek-ai/dsh-web-app` **不会**让它变成 web 型：
/// `dsh --profile <n> --help` 仍打印 headless 的用法、`--port` 变成未知参数、端口上没有服务。
/// 所以必须两个条件同时满足：有 web-app **且**没有任何其它 app。
pub fn is_web_capable(bundles: &[String]) -> bool {
    bundles.iter().any(|b| b.as_str() == WEB_APP)
        && !bundles
            .iter()
            .any(|b| OTHER_APPS.contains(&b.as_str()))
}

/// 一个可切换的 profile。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProfileEntry {
    pub name: String,
    /// bundles 能不能起 web（`is_web_capable`）。false 的在托盘里置灰。
    pub has_web_app: bool,
}

/// 从 profile 的 `package.json` 里读 `dsh.profile.bundles`。
///
/// 任何失败（读不出来 / 不是合法 JSON / 结构不符）一律返回空 `Vec`——调用方据此
/// 把该 profile 判为 `has_web_app: false`，宁可置灰，也不要把没验证过的 profile
/// 放进可切换列表。
pub(crate) fn read_bundles(package_json: &std::path::Path) -> Vec<String> {
    let Ok(text) = std::fs::read_to_string(package_json) else {
        return Vec::new();
    };
    let Ok(root) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    root.get("dsh")
        .and_then(|d| d.get("profile"))
        .and_then(|p| p.get("bundles"))
        .and_then(|b| b.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|v| v.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// 列出 `<home>/profiles` 下可切换的 profile，按名字字典序。
///
/// 「可切换」的判据（四条都要过）：
///   1. 是**目录**（用 `DirEntry::file_type()`，**不要**用 `path.is_dir()` —— 后者会跟随
///      junction。`profiles/node_modules` 就是一棵指回安装目录的 junction，必须排除）；
///   2. 名字不以 `.` 开头（`--from-default-profile` 的临时目录叫 `.<name>.staging-*`）；
///   3. `validate_boot_name` 通过 —— 这一条同时挡掉保留名 `desktop`（本机
///      `D:\DSH\Home\profiles\desktop` 真实存在，是官方 Electron 桌面端写的）、
///      `node_modules`、含路径分隔符或非法字符的名字；
///   4. 目录里有 `package.json`（"真的是个 profile"的强判据）。
///
/// 目录不存在或读不出来 → 空 `Vec`，不 panic（托盘重建不该因此炸掉）。
pub fn list(profiles_dir: &std::path::Path) -> Vec<ProfileEntry> {
    let mut out = Vec::new();
    let Ok(entries) = std::fs::read_dir(profiles_dir) else {
        return out;
    };
    for entry in entries.flatten() {
        // ① 目录且不跟随 junction
        let Ok(ft) = entry.file_type() else { continue };
        if !ft.is_dir() {
            continue;
        }
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        // ② 跳过 `.` 开头的临时目录
        if name.starts_with('.') {
            continue;
        }
        // ③ 名字必须能作为启动名（desktop / node_modules / 带分隔符的都在这里被挡）
        if validate_boot_name(name).is_err() {
            continue;
        }
        // ④ 必须有 package.json
        let pkg = entry.path().join("package.json");
        if !pkg.is_file() {
            continue;
        }
        out.push(ProfileEntry {
            name: name.to_string(),
            has_web_app: is_web_capable(&read_bundles(&pkg)),
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// profile 名只含 `[A-Za-z0-9_-]`，所以 `:` 是安全的分隔符。
pub fn menu_id_for(name: &str) -> String {
    format!("profile:{name}")
}

/// 托盘菜单事件 ID → profile 名。不是 profile 菜单项就返回 `None`。
pub fn parse_menu_id(id: &str) -> Option<&str> {
    id.strip_prefix("profile:")
}

/// 切换日常 profile：写配置 + （DSH 在跑时）重启它。
///
/// **顺序是本函数的全部意义**，一步都不能换：
///   ① 校验名 → ② 已当前则 no-op → ③ 目录与 web 能力 → ④ 状态闸 → ⑤ 活跃任务确认
///   → ⑥ **先校验启动参数** → ⑦ 写配置 → ⑧ 重启 → ⑨ 重建托盘
///
/// ⑥ 必须在 ⑦ 之前：否则参数非法时配置已经写成新 profile、DSH 却还在跑旧的，
/// 配置与运行态劈叉。⑧ 之前必须已经写过配置，`restart_dsh` 内部会重新读配置。
///
/// 任何一步不过，用户的 DSH 必须**原样在跑**——只有走到 ⑦⑧ 才动配置与进程。
#[tauri::command]
pub async fn switch_profile(
    app: AppHandle,
    name: String,
    // 单词参数名：多词名会被 Tauri 的 camelCase/snake_case 转换绕晕（见 restart_dsh 的注释）。
    force: Option<bool>,
) -> Result<(), String> {
    // ① 名字
    if let Err(e) = validate_boot_name(&name) {
        return Err(i18n::fmt("err_profile_bad", &[&e.to_string()]));
    }

    let cfg = crate::config::load(&app);
    let current = crate::config::active_profile(&cfg.profile);

    // ② 已经是当前 profile：no-op，一个字节都不写、一个进程都不动
    if name == current {
        process::log_launcher(
            &app,
            &i18n::fmt("log_profile_switch_noop", &[&current]),
        );
        return Ok(());
    }

    // ③ 目录与 web 能力（先于状态闸：目录不存在时不该让状态闸先挡掉一个真错误）
    let home = crate::config::validate_home_dir(&cfg.dsh_home_dir)?;
    let dir = std::path::PathBuf::from(&home).join("profiles").join(&name);
    let pkg = dir.join("package.json");
    if !pkg.is_file() {
        return Err(i18n::fmt(
            "err_profile_missing",
            &[&name, &dir.display().to_string()],
        ));
    }
    if !is_web_capable(&read_bundles(&pkg)) {
        return Err(i18n::fmt("err_profile_not_web", &[&name]));
    }

    // ④ 状态闸
    if crate::safe::is_active(&app) {
        return Err(i18n::t("err_safe_active_op").to_string());
    }
    let st = process::current_status(&app);
    let can_switch = st == "running" || st == "running-external";
    let can_defer = st == "idle" || st == "error" || st == "stopped";
    if !can_switch && !can_defer {
        // 有任务在飞时改配置只会让状态机精神分裂 —— 一个字节都不写
        return Err(i18n::fmt("err_profile_switch_busy", &[&st]));
    }

    // ⑤ 活跃任务确认（必须在异步运行时之外阻塞，不能占着工作线程）
    if !force.unwrap_or(false) {
        let tasks = crate::exit_guard::get_active_tasks(app.clone());
        if !tasks.is_empty() {
            let mut body = i18n::fmt("profile_switch_confirm_body", &[&name]);
            for t in tasks.iter().take(5) {
                body.push_str("\n· ");
                body.push_str(&t.title);
            }
            let app_for_dialog = app.clone();
            let confirmed = tauri::async_runtime::spawn_blocking(move || {
                // 照 `exit_guard::native_fallback_dialog` 的写法。`blocking_show` 会阻塞到
                // 用户点按钮，所以必须放在 spawn_blocking 里，不能占着异步运行时的工作线程，
                // 更不能落在主线程（同步 command 跑主线程，会重演 exit_guard 文档里那条死锁）。
                use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};
                app_for_dialog
                    .dialog()
                    .message(body)
                    .title(i18n::t("profile_switch_confirm_title"))
                    .kind(MessageDialogKind::Warning)
                    .buttons(MessageDialogButtons::OkCancelCustom(
                        i18n::t("profile_switch_btn_go").to_string(),
                        i18n::t("profile_switch_btn_cancel").to_string(),
                    ))
                    .blocking_show()
            })
            .await
            .unwrap_or(false);
            if !confirmed {
                process::log_launcher(&app, i18n::t("log_profile_switch_cancelled"));
                return Ok(());
            }
        }
    }

    // ⑥ 先校验启动参数：纯函数，零成本；真正 spawn 时 start_internal 会再跑一遍。
    //    参数非法时**绝不能**在这里返回 —— 配置还没写、进程还没动，用户的 DSH 原样在跑。
    crate::process::launch_args_for(&name, cfg.port, &cfg.extra_args)?;

    // ⑦ 写配置：单键读改写，不整份覆盖 —— 否则会顺手抹掉 mst_pending /
    //    office_bridge_pending（那些字段的注释里记着真实事故）。
    crate::config::write_config_key(&app, "profile", &name)?;

    if !can_switch {
        // DSH 没在跑：配置已写，重启由用户下一次「启动 DSH」触发
        process::log_launcher(
            &app,
            &i18n::fmt("log_profile_switch_deferred", &[&name]),
        );
        crate::rebuild_tray(&app);
        return Ok(());
    }

    // ⑧ 重启。`force: true` 是因为 ⑤ 已经问过人了。
    //    这里若返回 Err，配置已经写好 —— DSH 停在 error 态、配置指向新 profile，
    //    这是**一致**的（配置是唯一事实来源），如实报错，不回滚。
    process::restart_dsh(app.clone(), Some(true)).await?;

    process::log_launcher(
        &app,
        &i18n::fmt("log_profile_switched", &[&current, &name]),
    );

    // ⑨ 重建托盘：勾选要跟着走
    crate::rebuild_tray(&app);
    Ok(())
}

/// 设置页要的三样事实：能选的 profile、当前是哪个、当前 profile 的说明。
#[derive(Serialize)]
pub struct ProfileListItem {
    pub name: String,
    /// false = 没有 Web 界面，设置页下拉要置灰（与托盘同一判据 `is_web_capable`）
    pub has_web_app: bool,
    /// 这一项是不是当前 profile
    pub active: bool,
    /// bundle 数量（`read_bundles` 的长度），设置页用来提示"这个 profile 装了多少插件"
    pub bundle_count: usize,
    /// 能否归档：不是当前项、不是内置模板名、目录存在。前端据此决定「归档」下拉里放不放它。
    ///
    /// 判据放后端（唯一事实来源），别让前端自己拼规则 —— 前端拼出来的那份迟早和
    /// `archive_profile` 的闸门漂移。
    pub can_archive: bool,
}

#[derive(Serialize)]
pub struct ProfileListReport {
    /// 按名字字典序，与托盘顺序一致
    pub profiles: Vec<ProfileListItem>,
    /// `config::active_profile` 的结果 —— 列表里可能没有它（配置指向的目录被删了/改名了），
    /// 界面要能显示「当前配置指向 X，但它不在列表里」
    pub active: String,
    /// `<home>\profiles` 的绝对路径，设置页拿它显示给用户
    pub profiles_dir: String,
}

/// 设置页的 Profile 下拉：列表 + 当前项 + 目录路径。
///
/// 同步命令、纯读盘：`list` 与 `read_bundles` 都是微秒级，几十个文件而已，
/// 不需要 `async`（同步 command 跑主线程）。
///
/// 家目录非法时**如实报错**，不静默回落到 `web` —— 设置页此刻就是排障入口，
/// 把"家目录填错了"伪装成"只有一个 web"会让人找错方向。
#[tauri::command]
pub fn list_profiles(app: AppHandle) -> Result<ProfileListReport, String> {
    let cfg = crate::config::load(&app);
    let home = crate::config::validate_home_dir(&cfg.dsh_home_dir)?;
    let dir = std::path::PathBuf::from(&home).join("profiles");
    let active = crate::config::active_profile(&cfg.profile);
    let profiles = list(&dir)
        .into_iter()
        .map(|p| {
            let bundle_count = read_bundles(&dir.join(&p.name).join("package.json")).len();
            ProfileListItem {
                active: p.name == active,
                name: p.name.clone(),
                has_web_app: p.has_web_app,
                bundle_count,
                can_archive: can_archive_name(&p.name, &active),
            }
        })
        .collect();
    Ok(ProfileListReport {
        profiles,
        active,
        profiles_dir: dir.display().to_string(),
    })
}

/// 打开 `<家目录>\profiles`（托盘与设置页共用）。
///
/// 托盘路径保持「失败只记日志、不弹窗」的老纪律（见调用点）；设置页有 toast，
/// 所以这里把错误如实交出去，由调用方决定怎么显示。
///
/// 同步命令（跑主线程）：`create_dir_all` 与 `Command::spawn` 都是微秒级、不等待。
///
/// 放在 `profiles.rs` 而不是 `lib.rs` 的 crate 根：Tauri 2 的 `#[tauri::command]`
/// 会把 `__cmd__<name>` 宏 `pub use` 回定义所在模块，而 crate 根上它会与自己的
/// `macro_rules!` 定义撞名（E0255: reimported name）。现有命令全在子模块里，同理。
#[tauri::command]
pub fn open_profiles_dir(app: AppHandle) -> Result<(), String> {
    let cfg = crate::config::load(&app);
    let dir = std::path::PathBuf::from(crate::config::validate_home_dir(&cfg.dsh_home_dir)?)
        .join("profiles");
    std::fs::create_dir_all(&dir)
        .map_err(|e| format!("创建 profiles 目录失败：{}（{e}）", dir.display()))?;
    std::process::Command::new("explorer")
        .arg(dir.as_os_str())
        .spawn()
        .map_err(|e| format!("打开 Profile 目录失败：{e}"))?;
    Ok(())
}

/// 新建一个 profile：从内置 `web` 模板初始化，**不启动**。
///
/// DSH 没有 `profile create`。官方支持的「只建不跑」入口是
/// `dsh --profile <name> --from-default-profile web --dump-config` ——
/// 它会走 `prepareProfile → initializeProfileFromDefault → initProfile`，
/// 把 package.json / cordis.patch.yml / pnpm-workspace.yaml / cordis.yml 写出来，
/// 然后打印组合结果并退出（不监听端口、不留进程）。
///
/// **每一步失败都不能留下半成品**：`dir.exists()` 的预检尤其关键 —— DSH 的
/// `initializeProfileFromDefault` 遇到同名目录会**整体替换**（先 rename 到 previous 再删），
/// 少这一句就是一次手滑毁掉一个真 profile。
///
/// 命令是 `async` 的：它跑一个最长 120 秒的子进程，同步命令会被放在主线程上，
/// 整个窗口冻结 2 分钟。
/// 新建 Profile 的返回：建好的列表项 + 逐项能力注册结果。
#[derive(Serialize)]
pub struct CreateProfileReport {
    /// 建好之后的列表项（`bundle_count` 是**能力注册之后**的数量）
    pub profile: ProfileListItem,
    /// 逐项结果；没勾任何能力时是空数组
    pub capabilities: Vec<crate::capabilities::CapabilityResult>,
}

#[tauri::command]
pub async fn create_profile(
    app: AppHandle,
    name: String,
    // `Option` 而不是 `Vec`：前端漏传时按"什么都不勾"处理，
    // 不要因为一个缺字段让整条命令反序列化失败（多词参数名的坑见 restart_dsh 的注释）。
    capabilities: Option<Vec<String>>,
) -> Result<CreateProfileReport, String> {
    // ① 严格名校验：每条拒因映射到一条能照着做的文案
    if let Err(e) = validate_new_name(&name) {
        return Err(match e {
            // 保留名 `desktop` 走这条：boot 的 Reserved 就是它，文案够直白
            NewNameError::Boot(boot) => i18n::fmt("err_profile_bad", &[&boot.to_string()]),
            NewNameError::ShippedTemplate => {
                i18n::fmt("err_profile_new_shipped", &[&name.to_string()])
            }
            NewNameError::EcosystemReserved => {
                i18n::fmt("err_profile_new_reserved", &[&name.to_string()])
            }
            NewNameError::Uppercase => i18n::t("err_profile_new_uppercase").to_string(),
        });
    }
    // ①-b 能力 id 必须在注册表里 —— 必须排在建目录**之前**，
    //      否则拼错一个 id 却留下半个 profile。
    let caps = capabilities.unwrap_or_default();
    crate::capabilities::validate_ids(&caps)?;

    // ②③ 家目录 + 「目录已存在」预检（绝不能省，见函数头）
    let cfg = crate::config::load(&app);
    let home = crate::config::validate_home_dir(&cfg.dsh_home_dir)?;
    let dir = std::path::PathBuf::from(&home).join("profiles").join(&name);
    if dir.exists() {
        return Err(i18n::fmt("err_profile_exists", &[&name]));
    }

    // ④⑤ 拼命令：`dsh --profile <name> --from-default-profile web --dump-config`
    let Some((program, mut args)) = crate::py_bridge::dsh_argv(&app) else {
        return Err(i18n::t("err_profile_no_dsh").to_string());
    };
    args.extend(
        [
            "--profile".to_string(),
            name.clone(),
            "--from-default-profile".to_string(),
            "web".to_string(),
            "--dump-config".to_string(),
        ]
        .into_iter(),
    );

    // ⑥ 跑它。stdout 必须丢弃（34 KB 的 dump 会把管道写满、子进程阻塞、最后报超时，
    //    而错误信息会指向完全错误的方向），DSH_HOME 必须显式注入。
    let cwd = crate::config::cwd_of_home(&home)?;
    let (ok, stderr) = process::run_cmd_quiet_in(
        &program,
        &args,
        &cwd,
        &[("DSH_HOME", home.as_str())],
        std::time::Duration::from_secs(120),
    )?;
    if !ok {
        // stderr 尾部几行就是原因（DSH 的错误都在那里）；不再套第二层文案
        return Err(i18n::fmt("err_profile_create_fail", &[&tail_lines(&stderr, 6)]));
    }

    // ⑦ 校验产物。不删目录 —— 留下现场让人查，废弃的目录用归档收走。
    let pkg = dir.join("package.json");
    if !pkg.is_file() {
        return Err(i18n::fmt(
            "err_profile_create_fail",
            &[&format!("命令成功但没有 {}", pkg.display())],
        ));
    }
    let bundles = read_bundles(&pkg);
    if !is_web_capable(&bundles) {
        return Err(i18n::fmt(
            "err_profile_create_fail",
            &[&format!("{} 没有 Web 界面（目录保留，可自行归档）", dir.display())],
        ));
    }

    // ⑧ 把桌面端的语言/外观写进新 profile（best-effort）。
    //    不写的话切过去之后 DSH 界面会回到它自己的默认值 —— 新 profile 的
    //    cordis.patch.yml 只是空模板，不含 locale / ui-theme 条目。
    let _ = crate::config::sync_dsh_locale(&home, &name, &cfg.language);
    let _ = crate::config::sync_dsh_theme(&home, &name, &cfg.appearance);

    // ⑧-b 预装能力：逐项注册，失败不影响 profile 本身（用户可在交付报告里看到哪项没装上，
    //      也可以之后归档重来）。注册会往新 profile 的 package.json 里加 bundle 与依赖。
    let results = crate::capabilities::register_selected(&app, &name, &caps);

    // ⑨ 托盘与下拉都要看到它
    crate::rebuild_tray(&app);
    process::log_launcher(&app, &i18n::fmt("log_profile_created", &[&name]));
    // bundle_count 必须**注册之后**重新读，否则界面显示的是「2 个插件包」而实际已经 5 个
    let final_bundles = read_bundles(&pkg);
    Ok(CreateProfileReport {
        profile: ProfileListItem {
            bundle_count: final_bundles.len(),
            active: false,
            can_archive: true,
            has_web_app: is_web_capable(&final_bundles),
            name,
        },
        capabilities: results,
    })
}

/// 归档一个 profile：`profiles\<name>` → `profiles\.archived-<name>-<YYYYMMDD-HHMMSS>`。
///
/// 删除的替代品：**改名，绝不硬删**。一个 profile 目录里装着用户装过的全部插件和
/// 可能被手改过很多次的 `cordis.patch.yml`；而"回收站"在本项目里没有现成实现
/// （`Cargo.toml` 只有 `windows-sys`，没有 recycle-bin crate）。
///
/// 同盘 `std::fs::rename` 是原子的；`.` 前缀让 `list()` 自动跳过它，于是托盘与下拉里
/// 立刻消失。想恢复就把名字改回来。
///
/// **不递归删 `node_modules`、不跟随 junction** —— 改名根本不进入目录，天然安全。
/// （`profiles\<name>\node_modules` 可能含指回安装目录的 junction，任何递归删除
/// 都是灾难；这也是本项目在别处守了很久的同一条纪律。）
#[tauri::command]
pub fn archive_profile(app: AppHandle, name: String) -> Result<String, String> {
    // 归档目标必须先是能启动的名字（宽判据即可）；`desktop` 会被它一并挡住
    if let Err(e) = validate_boot_name(&name) {
        return Err(i18n::fmt("err_profile_bad", &[&e.to_string()]));
    }
    let cfg = crate::config::load(&app);
    let home = crate::config::validate_home_dir(&cfg.dsh_home_dir)?;
    let profiles_dir = std::path::PathBuf::from(&home).join("profiles");
    let dir = profiles_dir.join(&name);
    let active = crate::config::active_profile(&cfg.profile);

    // 归档正在跑的 profile 会让配置指向一个不存在的目录，下次启动静默回落 web
    if name == active {
        return Err(i18n::fmt("err_profile_archive_active", &[&name]));
    }
    // 内置模板不能归档（`web` 被归档后 DSH 会重建一个空的，用户的插件看起来就没了）
    if SHIPPED_TEMPLATES.iter().any(|t| name.eq_ignore_ascii_case(t)) {
        return Err(i18n::fmt("err_profile_archive_shipped", &[&name]));
    }
    if !dir.is_dir() {
        return Err(i18n::fmt(
            "err_profile_missing",
            &[&name, &dir.display().to_string()],
        ));
    }

    let ts = crate::safe::local_timestamp_compact();
    let archive = archive_path_for(&profiles_dir, &name, &ts, |p| p.exists());
    std::fs::rename(&dir, &archive).map_err(|e| {
        i18n::fmt(
            "err_profile_archive_fail",
            &[&format!("{} → {}（{e}）", dir.display(), archive.display())],
        )
    })?;

    crate::rebuild_tray(&app);
    let to = archive.to_string_lossy().to_string();
    process::log_launcher(&app, &i18n::fmt("log_profile_archived", &[&name, &to]));
    Ok(to)
}

/// 取文本尾部 n 行并用 " / " 连成一行（子进程的 stderr 尾部就是失败原因）。
fn tail_lines(text: &str, n: usize) -> String {
    let kept: Vec<&str> = text
        .lines()
        .map(str::trim_end)
        .filter(|l| !l.is_empty())
        .rev()
        .take(n)
        .collect();
    kept.iter().rev().map(|l| format!("{l}")).collect::<Vec<_>>().join(" / ")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 测试临时目录名的序号（跨进程靠 pid 区分）。
    static TMP_SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

    /// 保留名的大小写敏感性：CLI 比的是 `toLowerCase()`，这里必须一致，
    /// 否则 `Desktop` 能溜过启动器这侧、白跑一次必败命令。
    #[test]
    fn reserved_name_is_case_insensitive() {
        for n in ["desktop", "Desktop", "DESKTOP"] {
            assert_eq!(
                validate_boot_name(n),
                Err(NameError::Reserved),
                "{n} 应判为保留名"
            );
        }
    }

    #[test]
    fn empty_names_are_rejected() {
        for n in ["", "   ", "\t"] {
            assert_eq!(validate_boot_name(n), Err(NameError::Empty), "{n:?} 应判为空");
        }
    }

    #[test]
    fn path_like_names_are_rejected() {
        for n in ["a/b", "a\\b", ".", "..", "node_modules", "Node_Modules"] {
            assert_eq!(
                validate_boot_name(n),
                Err(NameError::PathLike),
                "{n} 应判为像路径"
            );
        }
    }

    #[test]
    fn non_ascii_or_special_chars_are_rejected() {
        for n in ["a b", "a;b", "桌面"] {
            assert_eq!(
                validate_boot_name(n),
                Err(NameError::BadChar),
                "{n} 应判为非法字符"
            );
        }
    }

    #[test]
    fn length_bound_is_exactly_max_len() {
        assert_eq!(validate_boot_name(&"a".repeat(65)), Err(NameError::TooLong));
        assert_eq!(validate_boot_name(&"a".repeat(64)), Ok(()));
    }

    #[test]
    fn ordinary_names_pass_including_uppercase() {
        for n in ["web", "dev", "my-profile_2", "ByDev"] {
            assert_eq!(validate_boot_name(n), Ok(()), "{n} 应可通过");
        }
    }

    #[test]
    fn display_tags_are_stable_for_logs() {
        assert_eq!(NameError::Empty.to_string(), "empty");
        assert_eq!(NameError::TooLong.to_string(), "too long");
        assert_eq!(NameError::PathLike.to_string(), "looks like a path");
        assert_eq!(NameError::Reserved.to_string(), "reserved name");
        assert_eq!(NameError::BadChar.to_string(), "illegal characters");
    }

    // ---------- P2：web 能力判定 ----------

    /// 只有 base + web-app 才是 web 型。
    #[test]
    fn web_capable_needs_web_app() {
        assert!(is_web_capable(&[
            "@deepseek-ai/dsh-base".to_string(),
            "@deepseek-ai/dsh-web-app".to_string(),
        ]));
        assert!(!is_web_capable(&["@deepseek-ai/dsh-base".to_string()]));
        assert!(!is_web_capable(&[]));
    }

    /// **混合型不算 web**：一个 profile 只能有一个 app —— 往 headless 型 profile 里
    /// 补 web-app 不会让它变成 web 型（`--port` 仍是未知参数、端口上没有服务）。
    #[test]
    fn web_capable_rejects_mixed_app_profiles() {
        assert!(!is_web_capable(&[
            "@deepseek-ai/dsh-web-app".to_string(),
            "@deepseek-ai/dsh-headless".to_string(),
        ]));
        for other in OTHER_APPS {
            assert!(
                !is_web_capable(&[WEB_APP.to_string(), other.to_string()]),
                "{other} 与 web 混装时不该判为 web 型"
            );
        }
    }

    // ---------- P2：菜单 ID 往返 ----------

    #[test]
    fn menu_id_roundtrip() {
        assert_eq!(menu_id_for("dev"), "profile:dev");
        assert_eq!(parse_menu_id("profile:dev"), Some("dev"));
        // 非 profile 菜单项不能被误判成 profile
        assert_eq!(parse_menu_id("show_window"), None);
        assert_eq!(parse_menu_id("start_dsh"), None);
        assert_eq!(parse_menu_id("profile_open_dir"), None);
        assert_eq!(parse_menu_id("quit_app"), None);
    }

    // ---------- P2：发现 ----------

    /// 造一个 profiles 目录，返回它的路径。
    fn scratch_profiles(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "dsh-profiles-test-{}-{}-{tag}",
            std::process::id(),
            TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("建测试目录");
        dir
    }

    /// 造一个 profile 目录（含 package.json）。
    fn make_profile(root: &std::path::Path, name: &str, bundles: &[&str]) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).expect("建 profile 目录");
        let bundles_json = bundles
            .iter()
            .map(|b| format!("\"{b}\""))
            .collect::<Vec<_>>()
            .join(",");
        let pkg = format!(
            "{{\"name\":\"dsh-profile-{name}\",\"private\":true,\"dsh\":{{\"profile\":{{\"bundles\":[{bundles_json}]}}}}}}"
        );
        std::fs::write(dir.join("package.json"), pkg).expect("写 package.json");
    }

    /// 列表只收「真的是 profile」的目录：跳过保留名、隐藏目录、缺 package.json 的、
    /// 以及 junction/文件；headless 型照收但标成无 Web 界面。
    #[test]
    fn list_filters_to_real_profiles() {
        let root = scratch_profiles("filter");
        make_profile(&root, "dev", &["@deepseek-ai/dsh-base", WEB_APP]);
        make_profile(&root, "headless", &["@deepseek-ai/dsh-headless"]);
        make_profile(&root, "desktop", &[WEB_APP]); // 保留名：CLI 独占，必须排除
        make_profile(&root, ".archived-x", &[WEB_APP]); // 隐藏目录：排除
        make_profile(&root, "node_modules", &[WEB_APP]); // PathLike：排除
        // 无 package.json 的散目录
        std::fs::create_dir_all(root.join("loose")).unwrap();
        // 普通文件
        std::fs::write(root.join("stray.txt"), "x").unwrap();

        let got = list(&root);
        let names: Vec<&str> = got.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["dev", "headless"], "只应收 dev 与 headless");
        assert!(got[0].has_web_app, "dev 有 web-app，应为 web 型");
        assert!(!got[1].has_web_app, "headless 型不该是 web 型");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// `desktop` 即使**带着 web-app** 也必须被排除 —— 它是 CLI 保留给 Electron 的名字，
    /// 而本机 `profiles\desktop` 恰恰有 web-app 的 bundles（官方桌面端写的）。
    /// 只看 bundles 会把它放进可切换列表，点下去必然失败。
    #[test]
    fn list_excludes_reserved_desktop_even_with_web_app() {
        let root = scratch_profiles("reserved");
        make_profile(&root, "desktop", &[WEB_APP]);
        make_profile(&root, "web", &[WEB_APP]);
        let got = list(&root);
        let names: Vec<&str> = got.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec!["web"], "desktop 不可出现在列表里");
        let _ = std::fs::remove_dir_all(&root);
    }

    /// 目录不存在 → 空列表，不 panic（托盘重建不该因此炸掉）。
    #[test]
    fn list_on_missing_dir_is_empty() {
        let missing = std::env::temp_dir().join("dsh-profiles-does-not-exist-2026");
        assert!(list(&missing).is_empty());
    }

    /// 读不出 / 坏 JSON / 没有 bundles 一律空 Vec。
    #[test]
    fn read_bundles_tolerates_broken_files() {
        let root = scratch_profiles("bundles");
        let bad = root.join("bad.json");
        std::fs::write(&bad, "{not json").unwrap();
        assert!(read_bundles(&bad).is_empty(), "坏 JSON 应返回空");

        let no_bundles = root.join("no-bundles.json");
        std::fs::write(&no_bundles, r#"{"name":"x"}"#).unwrap();
        assert!(read_bundles(&no_bundles).is_empty(), "没有 bundles 应返回空");

        let missing = root.join("missing.json");
        assert!(read_bundles(&missing).is_empty(), "文件不存在应返回空");

        let ok = root.join("ok.json");
        std::fs::write(&ok, r#"{"dsh":{"profile":{"bundles":["a","b"]}}}"#).unwrap();
        assert_eq!(read_bundles(&ok), vec!["a".to_string(), "b".to_string()]);
        let _ = std::fs::remove_dir_all(&root);
    }

    // ---------- P3：设置页契约（字段名一改，JS 只会静默拿到 undefined） ----------

    #[test]
    fn profile_list_item_json_shape_is_stable() {
        let item = ProfileListItem {
            name: "dev".to_string(),
            has_web_app: true,
            active: false,
            bundle_count: 3,
            can_archive: true,
        };
        let j = serde_json::to_value(&item).unwrap();
        for k in ["name", "has_web_app", "active", "bundle_count"] {
            assert!(j.get(k).is_some(), "缺少字段 {k}：{j}");
        }
        assert_eq!(j["name"], "dev");
        assert_eq!(j["has_web_app"], true);
        assert_eq!(j["active"], false);
        assert_eq!(j["bundle_count"], 3);
    }

    #[test]
    fn profile_list_report_json_shape_is_stable() {
        let report = ProfileListReport {
            profiles: vec![ProfileListItem {
                name: "web".to_string(),
                has_web_app: true,
                active: true,
                bundle_count: 16,
                can_archive: false,
            }],
            active: "web".to_string(),
            profiles_dir: r"D:\DSH\Home\profiles".to_string(),
        };
        let j = serde_json::to_value(&report).unwrap();
        for k in ["profiles", "active", "profiles_dir"] {
            assert!(j.get(k).is_some(), "缺少字段 {k}：{j}");
        }
        assert_eq!(j["profiles"].as_array().map(|a| a.len()), Some(1));
        assert_eq!(j["active"], "web");
    }

    /// P4 新增的 `can_archive`：前端归档下拉直接读它，字段名对不上就是空列表。
    #[test]
    fn profile_list_item_exposes_can_archive() {
        let item = ProfileListItem {
            name: "dev".to_string(),
            has_web_app: true,
            active: false,
            bundle_count: 3,
            can_archive: true,
        };
        let j = serde_json::to_value(&item).unwrap();
        assert_eq!(j["can_archive"], true);
        for k in ["name", "has_web_app", "active", "bundle_count", "can_archive"] {
            assert!(j.get(k).is_some(), "缺少字段 {k}：{j}");
        }
    }

    // ---------- P4：严格新建名校验 ----------

    /// 内置模板名**能启动但不能新建**（DSH 的 initializeProfileFromDefault 直接拒绝）。
    /// `Web` 也必须落到这一条而不是「大写」—— 用户改成小写还是会撞墙。
    #[test]
    fn new_name_rejects_shipped_templates() {
        for n in ["web", "Web", "headless", "acp", "sdk", "sdk-minimal", "SDK-MINIMAL"] {
            assert_eq!(
                validate_new_name(n),
                Err(NewNameError::ShippedTemplate),
                "{n} 应判为内置模板名"
            );
        }
    }

    #[test]
    fn new_name_rejects_ecosystem_reserved() {
        for n in ["backup", "rescue", "reserve", "dsh-tui", "Backup"] {
            assert_eq!(
                validate_new_name(n),
                Err(NewNameError::EcosystemReserved),
                "{n} 应判为生态保留名"
            );
        }
    }

    /// 大写只在**不是模板名/保留名**时才报 —— 否则那条信息没用。
    #[test]
    fn new_name_rejects_uppercase() {
        assert_eq!(validate_new_name("MyDev"), Err(NewNameError::Uppercase));
        assert_eq!(validate_new_name("Dev"), Err(NewNameError::Uppercase));
    }

    /// 启动校验的拒因原样透传（`Boot(...)`），保留名 `desktop` 也走这条。
    #[test]
    fn new_name_inherits_boot_rejections() {
        assert_eq!(
            validate_new_name("desktop"),
            Err(NewNameError::Boot(NameError::Reserved))
        );
        assert_eq!(
            validate_new_name("a/b"),
            Err(NewNameError::Boot(NameError::PathLike))
        );
        assert_eq!(
            validate_new_name(""),
            Err(NewNameError::Boot(NameError::Empty))
        );
        assert_eq!(
            validate_new_name("a b"),
            Err(NewNameError::Boot(NameError::BadChar))
        );
    }

    #[test]
    fn new_name_accepts_ordinary_lowercase() {
        for n in ["dev", "work-2", "a_b", "minimal"] {
            assert_eq!(validate_new_name(n), Ok(()), "{n} 应可新建");
        }
    }

    /// 归档名撞名时追加 -2、-3（同一秒内重试归档是真实场景）。
    #[test]
    fn archive_path_appends_suffix_on_conflict() {
        let dir = std::path::Path::new(r"D:\DSH\Home\profiles");
        let ts = "20261209-153000";
        // 没有冲突 → 原始名
        let first = archive_path_for(dir, "dev", ts, |_| false);
        assert_eq!(first.file_name().unwrap(), ".archived-dev-20261209-153000");
        // 第一个被占 → -2；-2 也被占 → -3
        let used = std::cell::RefCell::new(vec![first.clone()]);
        let second = archive_path_for(dir, "dev", ts, |p| used.borrow().contains(&p.to_path_buf()));
        assert_eq!(second.file_name().unwrap(), ".archived-dev-20261209-153000-2");
        used.borrow_mut().push(second.clone());
        let third = archive_path_for(dir, "dev", ts, |p| used.borrow().contains(&p.to_path_buf()));
        assert_eq!(third.file_name().unwrap(), ".archived-dev-20261209-153000-3");
        // 始终落在同一个父目录（同盘 rename 的前提）
        assert_eq!(third.parent().unwrap(), dir);
    }

    /// 归档判据：当前项与内置模板都不能归档。
    #[test]
    fn can_archive_excludes_active_and_templates() {
        assert!(!can_archive_name("web", "web"), "当前项不能归档");
        assert!(!can_archive_name("web", "dev"), "内置模板不能归档");
        assert!(!can_archive_name("headless", "dev"), "内置模板不能归档");
        assert!(can_archive_name("devdemo", "web"), "普通 profile 可以归档");
    }

    /// 回归：归档产生的 `.archived-*` 必须被 `list()` 跳过 —— 否则托盘与下拉里
    /// 会出现一个已经「不存在」的 profile。
    #[test]
    fn list_skips_archived_entries() {
        let root = scratch_profiles("archived");
        make_profile(&root, "web", &[WEB_APP]);
        make_profile(&root, ".archived-devdemo-20261209-153000", &[WEB_APP]);
        let names: Vec<String> = list(&root).into_iter().map(|e| e.name).collect();
        assert_eq!(names, vec!["web".to_string()], "归档项不该出现在列表里");
        let _ = std::fs::remove_dir_all(&root);
    }
}
