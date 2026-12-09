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

    // ⑦ 写配置：单键读改写，不整份覆盖 —— 否则会顺手抹掉 kb_pending /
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
                name: p.name,
                has_web_app: p.has_web_app,
                bundle_count,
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
}
