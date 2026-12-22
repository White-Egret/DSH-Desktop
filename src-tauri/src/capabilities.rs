//! 「桌面能力」注册表：新建 Profile 时可预装、以及给已存在 Profile 补装的可选能力。
//!
//! **新增一项能力只需要改两处**：
//!   1. 本文件的 `CAPABILITIES` 加一条（id + 可用判据 + 注册函数 + 默认是否勾选）；
//!   2. `i18n.rs` / `i18n.js` 各加一条 `cap_<id>` 文案。
//! 前端（index.html / main.js）**一行都不用改** —— 勾选框由 `list_desktop_capabilities`
//! 的返回值渲染，id 只作为数据传递；**默认勾选也由这张表的 `default_checked` 决定**，
//! 前端只知道读 `c.default_checked`，不认识任何具体 id。
//!
//! 为什么放这里而不是塞进 `profiles.rs`：这张表将来会被「安装/卸载」页复用
//! （那里也要按同一套判据显示"可装/已装"），独立模块才不会变成 profile 的私产。

use serde::Serialize;
use tauri::AppHandle;

use crate::i18n;

/// 一项能力。
#[derive(Clone, Copy)]
struct CapabilityDef {
    /// 稳定 id：只出现在后端与 i18n key 里（`cap_<id>`），前端不写死。
    id: &'static str,
    /// 这项能力在 profile 里对应的包名（一个或多个）。用来判断"当前 profile 装没装"，
    /// 不必为每项能力再写一个 `is_registered` —— `py_bridge::bundle_registered_named`
    /// 对任意包名都成立。
    packages: &'static [&'static str],
    /// 新建 Profile 时是否默认勾选。**只有 `mst` 是 `true`**（用户要求
    /// 「记忆，技能与工具」默认勾选）；其它能力的默认是未勾。
    default_checked: bool,
    /// 现在能不能装进去。Err 是"不可用原因"的 i18n key。
    available: fn(&AppHandle) -> Result<(), &'static str>,
    /// 注册进指定 profile。
    register: fn(&AppHandle, &str) -> Result<(), String>,
}

/// 顺序即界面顺序。
const CAPABILITIES: &[CapabilityDef] = &[
    CapabilityDef {
        id: "python-bridge",
        packages: &["@local/dsh-desktop-python-bridge"],
        default_checked: false,
        available: crate::py_bridge::capability_available,
        register: crate::py_bridge::ensure_registered_in_profile,
    },
    CapabilityDef {
        id: "office-bridge",
        packages: &["@local/dsh-desktop-office-bridge"],
        default_checked: false,
        available: crate::office::capability_available,
        register: crate::office::ensure_registered_in_profile,
    },
    CapabilityDef {
        // 记忆，技能与工具 = dsh-tool-search + dsh-memory2skill（原 kb 能力已改名）
        id: "mst",
        packages: &["dsh-tool-search", "dsh-memory2skill"],
        default_checked: true,
        available: crate::mst::capability_available,
        register: crate::mst::ensure_registered_in_profile,
    },
];

#[derive(Serialize)]
pub struct DesktopCapability {
    pub id: String,
    pub available: bool,
    /// 新建 Profile 时是否默认勾选（来自注册表；不可用时前端不得勾上）。
    pub default_checked: bool,
    /// 当前 profile 里是不是已经装好了（全部 packages 都在）。
    /// 新建框用不到（新 profile 恒 false），「装能力…」用它把已装的项勾上并置灰。
    pub installed: bool,
    /// 不可用时的原因（已本地化）；可用时为空串。
    pub reason: String,
}

#[derive(Serialize)]
pub struct CapabilityResult {
    pub id: String,
    pub ok: bool,
    /// 失败原因（已本地化）；成功时为空串。
    pub error: String,
}

/// 给设置页/新建框用：哪些能力可勾选、当前 profile 里已经装了哪些、不可选的原因。
#[tauri::command]
pub fn list_desktop_capabilities(app: AppHandle) -> Vec<DesktopCapability> {
    let cfg = crate::config::load(&app);
    let profile = crate::config::active_profile(&cfg.profile);
    CAPABILITIES
        .iter()
        .map(|c| {
            let (available, reason) = match (c.available)(&app) {
                Ok(()) => (true, String::new()),
                Err(key) => (false, i18n::t(key).to_string()),
            };
            // 已装 = 这项能力的**全部**包都在当前 profile 里（mst 是两个包）
            let installed = c
                .packages
                .iter()
                .all(|pkg| crate::py_bridge::bundle_registered_named(&profile, pkg));
            DesktopCapability {
                id: c.id.to_string(),
                available,
                default_checked: c.default_checked,
                installed,
                reason,
            }
        })
        .collect()
}

/// 校验一组 id 都是注册表里的（在建目录**之前**调，避免拼错一个 id 却留下半个 profile）。
pub(crate) fn validate_ids(ids: &[String]) -> Result<(), String> {
    for id in ids {
        if !CAPABILITIES.iter().any(|c| c.id == id) {
            return Err(i18n::fmt("err_capability_unknown", &[&id]));
        }
    }
    Ok(())
}

/// 按注册表顺序逐个注册（**与请求顺序无关**，这样界面顺序 = 执行顺序）。
/// 一个失败不影响后面的；失败项如实返回，profile 本身保留。
pub(crate) fn register_selected(
    app: &AppHandle,
    profile: &str,
    ids: &[String],
) -> Vec<CapabilityResult> {
    CAPABILITIES
        .iter()
        .filter(|c| ids.iter().any(|id| id == c.id))
        .map(|c| match (c.available)(app) {
            Err(key) => CapabilityResult {
                id: c.id.to_string(),
                ok: false,
                error: i18n::t(key).to_string(),
            },
            Ok(()) => match (c.register)(app, profile) {
                Ok(()) => CapabilityResult {
                    id: c.id.to_string(),
                    ok: true,
                    error: String::new(),
                },
                Err(e) => CapabilityResult {
                    id: c.id.to_string(),
                    ok: false,
                    error: e,
                },
            },
        })
        .collect()
}

#[derive(Serialize)]
pub struct InstallCapabilitiesReport {
    /// 安装过程中 DSH 被重启过（原本在跑）
    pub restarted: bool,
    pub results: Vec<CapabilityResult>,
}

/// 把选中的能力装进**当前** profile。
///
/// 与新建时的注册有一条关键差异：**当前 profile 正被运行中的 DSH 持有**，
/// 往里面跑 pnpm 会与正在读它的 DSH 相撞（这就是全项目一直用 pending 的原因）。
/// 所以这里走「停 → 装 → 起」：用户点的是一次明确的安装动作，接受一次重启；
/// 有活跃会话时**拒绝**（不弹框 —— 这是设置页的普通按钮，不是重启按钮，
/// 别让它在用户没预期的地方弹一个原生确认框），文案让用户先等会话结束。
#[tauri::command]
pub async fn install_capabilities(
    app: AppHandle,
    capabilities: Vec<String>,
) -> Result<InstallCapabilitiesReport, String> {
    validate_ids(&capabilities)?;
    if crate::safe::is_active(&app) {
        return Err(i18n::t("err_safe_active_op").to_string());
    }
    let cfg = crate::config::load(&app);
    let profile = crate::config::active_profile(&cfg.profile);
    let st = crate::process::current_status(&app);
    let was_running = st == "running" || st == "running-external";
    if !was_running && !matches!(st.as_str(), "idle" | "error" | "stopped") {
        return Err(i18n::fmt("err_profile_switch_busy", &[&st]));
    }
    if was_running {
        let tasks = crate::exit_guard::get_active_tasks(app.clone());
        if !tasks.is_empty() {
            return Err(i18n::fmt("err_caps_active_tasks", &[&tasks.len()]));
        }
        crate::process::stop_internal(&app)?;
    }
    // 装的过程中任何一步失败都不提前 return —— 先把每项都试完，再把 DSH 拉回来
    let results = register_selected(&app, &profile, &capabilities);
    if was_running {
        crate::process::start_internal(&app)?;
    }
    crate::rebuild_tray(&app);
    Ok(InstallCapabilitiesReport {
        restarted: was_running,
        results,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_unique_and_stable() {
        let mut ids: Vec<&str> = CAPABILITIES.iter().map(|c| c.id).collect();
        let before = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), before, "能力 id 必须唯一");
        assert!(
            ids.contains(&"python-bridge"),
            "现有三项的 id 不能改（i18n key 依赖它）"
        );
        assert!(ids.contains(&"office-bridge"));
        assert!(
            ids.contains(&"mst"),
            "「记忆，技能与工具」的能力 id 是 mst（原 kb 已改名）"
        );
        assert!(!ids.contains(&"kb"), "旧的 kb 能力 id 已废弃");
    }

    /// 用户要求：勾选清单里只有「记忆，技能与工具」（dsh-memory2skill + dsh-tool-search）默认勾选。
    #[test]
    fn only_mst_is_checked_by_default() {
        for c in CAPABILITIES {
            assert_eq!(
                c.default_checked,
                c.id == "mst",
                "能力 {} 的 default_checked 不对",
                c.id
            );
        }
        let checked: Vec<&str> = CAPABILITIES
            .iter()
            .filter(|c| c.default_checked)
            .map(|c| c.id)
            .collect();
        assert_eq!(checked, vec!["mst"]);
        // mst 对应两个包：tool-search 在前、memory2skill 在后
        let mst = CAPABILITIES.iter().find(|c| c.id == "mst").unwrap();
        assert_eq!(mst.packages, &["dsh-tool-search", "dsh-memory2skill"][..]);
    }

    #[test]
    fn validate_ids_rejects_unknown() {
        assert!(validate_ids(&[]).is_ok());
        assert!(validate_ids(&["python-bridge".to_string()]).is_ok());
        assert!(validate_ids(&["mst".to_string()]).is_ok());
        let e = validate_ids(&["nope".to_string()]).unwrap_err();
        assert!(e.contains("nope"), "错误里要带上是哪个 id：{e}");
    }

    /// 前端读的是 `id` / `available` / `default_checked` / `installed` / `reason`，
    /// 字段名对不上时 Tauri IPC 静默给 undefined（默认勾选就会静默失效）。
    #[test]
    fn json_shape_is_stable() {
        let j = serde_json::to_string(&DesktopCapability {
            id: "mst".into(),
            available: false,
            default_checked: true,
            installed: true,
            reason: "x".into(),
        })
        .unwrap();
        for k in [
            "\"id\"",
            "\"available\"",
            "\"default_checked\"",
            "\"installed\"",
            "\"reason\"",
        ] {
            assert!(j.contains(k), "{k} 缺失：{j}");
        }
        let r = serde_json::to_string(&CapabilityResult {
            id: "mst".into(),
            ok: true,
            error: String::new(),
        })
        .unwrap();
        for k in ["\"id\"", "\"ok\"", "\"error\""] {
            assert!(r.contains(k), "{k} 缺失：{r}");
        }
    }
}
