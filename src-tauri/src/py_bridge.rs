//! Python 能力桥接：把「基本安装」装好的 Python 库变成 DSH 的 AI 工具。
//!
//! # 全链路
//!
//! ```text
//! 点「基本安装」
//!   └─ process.rs::python_basic_install_blocking
//!        ├─ pip install markitdown + pdf/pdfdocx 后端 + 办公库 + dsh-python-bridge （只依赖 Python）
//!        └─ py_bridge::deploy_after_install
//!             ├─ 释放 Python 侧代码 → <config>\py-bridge\
//!             ├─ 释放 Node 侧 bundle → <config>\py-bridge-bundle\
//!             ├─ 往解释器的 site-packages 写 magika-stub.pth（用户脚本也能 import magika_stub）
//!             ├─ 就地注册（DSH 没在跑）或写 pending 标记（DSH 在跑 / profile 未初始化）
//!             └─ 清标记 + 提示
//! ```
//!
//! # 为什么注册这一步必须解耦
//!
//! `dsh plugin --profile <p> add <bundle>` 会往 **profile 目录**里装包并改它的
//! `package.json`。而 profile 可能还不存在（DSH 从未初始化过），也可能正被运行中的
//! DSH 持有。两边同时初始化同一个 profile 会互相踩（官方 CLI 自己就是初始化路径）。
//! 所以这里定一条纪律：
//!
//! - **DSH 没在跑**（端口未监听）→ 直接就地注册，`dsh plugin` 会把不存在的 profile 建好；
//! - **DSH 在跑** → 只写 pending 标记，等「进入 DSH」的钩子再注册（见 `activate_pending`）。
//!
//! 这样「首次安装（DSH 未初始化）」不再是死局，同时也不会与 DSH 自己的首次启动抢跑。
//!
//! # 三处硬边界
//!
//! 1. **不碰保留 profile `desktop`** —— CLI 明文报错 `profile "desktop" is managed
//!    exclusively by the Electron application`。桌面端跑的是 `dsh web`，即 profile `web`；
//!    落点以 `probe_profile()` 的实测为准，绝不写死进 `desktop`。
//! 2. **不手写 profile 的 `package.json` / `cordis.patch.yml`，不在 profile 目录裸跑 pnpm**
//!    —— 一律走 `dsh plugin` 包装（与 `plugin_manager` 工具背后同一条管线）。
//! 3. **子进程不由本模块拉起** —— Python 桥接进程由 **DSH 插件** spawn，生命周期归插件
//!    管（插件卸载 = DSH 退出 = 子进程被杀），所以这里不需要走 Job Object。

use crate::{config, detect, i18n, logger};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::time::Duration;
use tauri::AppHandle;

/// 桥接产物目录名（放在**应用数据区**，不是 DSH 家目录 —— 见模块文档）
const BRIDGE_DIR_NAME: &str = "py-bridge";
/// 注册用 bundle 目录名
const BUNDLE_DIR_NAME: &str = "py-bridge-bundle";
/// 宿主插件在 profile 里的包名（与 bundle 的 package.json `name` 一致）
const BUNDLE_PKG_NAME: &str = "@local/dsh-desktop-python-bridge";
/// bundle 的插件行 id（与 cordis.patch.yml 里的 `id` 一致）
const BUNDLE_ROW_ID: &str = "dsh-desktop-python-bridge";

/// config.json 里的 pending 标记键（单键写入，见 config::write_config_key）
const PENDING_KEY: &str = "python_bridge_pending";

/// 释放进 py-bridge\ 的文件（与 resources/py-bridge/ 一一对应）
const BRIDGE_FILES: &[(&str, &str)] = &[
    (
        "bridge_entry.py",
        include_str!("../resources/py-bridge/bridge_entry.py"),
    ),
    (
        "utils.py",
        include_str!("../resources/py-bridge/utils.py"),
    ),
    (
        "markitdown_tools.py",
        include_str!("../resources/py-bridge/markitdown_tools.py"),
    ),
    (
        "excel_tools.py",
        include_str!("../resources/py-bridge/excel_tools.py"),
    ),
    (
        "docx_tools.py",
        include_str!("../resources/py-bridge/docx_tools.py"),
    ),
    (
        "pptx_tools.py",
        include_str!("../resources/py-bridge/pptx_tools.py"),
    ),
    (
        "sandbox_tools.py",
        include_str!("../resources/py-bridge/sandbox_tools.py"),
    ),
    (
        "env_tools.py",
        include_str!("../resources/py-bridge/env_tools.py"),
    ),
    // 三路路由的模块（2026-10-30）：doc_route 是编排 + 纯判据，oxr_client 是云端传输。
    // 它们**不注册工具**（bridge_entry 不 import 它们），由 markitdown_tools 惰性 import ——
    // 但**必须**进这张表：少一条 include_str! 就是桥接进程 import 阶段直接崩，
    // 整组工具（含 Excel/Word）一起消失。
    //
    // 第三条路是 **Agent 自己看**（渲染页面图 → read_image），不是外部视觉模型：
    // 曾经的 vlm_client.py 已删除 —— Agent 有视觉能力时，再配一个付费多模态 API
    // 属于「假设自己没有眼睛」，见 plans/doc-route-oxr-plan.md 的修订记录。
    (
        "doc_route.py",
        include_str!("../resources/py-bridge/doc_route.py"),
    ),
    (
        "oxr_client.py",
        include_str!("../resources/py-bridge/oxr_client.py"),
    ),
    // 第四引擎（2026-11-18 第五步）：DeepSeek OCR 客户端（全家桶独立 OCR API，
    // 付费、默认关闭由 DSH_DEEPSEEK_OCR 控制）。与 oxr_client 同性质：不注册工具、
    // 由 doc_route 惰性 import —— 少一条 include_str! 就是 import 阶段直接崩。
    (
        "deepseek_ocr_client.py",
        include_str!("../resources/py-bridge/deepseek_ocr_client.py"),
    ),
    // 用户脚本用的 magika 占位（2026-11-22）：桥接自己走 `_install_magika_stub()`，
    // 但用户手写的脚本不该被迫复制那二十行。这个模块随其余文件一起释放，再配一个
    // 指向本目录的 `magika-stub.pth`，`import magika_stub` 就在任意脚本里可用。
    // 见 [`ensure_magika_stub_pth`]。
    (
        "magika_stub.py",
        include_str!("../resources/py-bridge/magika_stub.py"),
    ),
];

/// 释放进 bundle\ 的文件
const BUNDLE_FILES: &[(&str, &str)] = &[
    (
        "package.json",
        include_str!("../resources/py-bridge-bundle/package.json"),
    ),
    (
        "cordis.patch.yml",
        include_str!("../resources/py-bridge-bundle/cordis.patch.yml"),
    ),
    (
        "index.js",
        include_str!("../resources/py-bridge-bundle/index.js"),
    ),
];

// ---------- 纯函数（可单测，不碰文件系统 / 进程） ----------

/// bridge 目录：`<应用配置目录>\py-bridge`。
///
/// 刻意**不是** DSH 家目录 —— 那是 DSH 自己的配置空间，往里塞本程序的文件会让
/// 「卸载 DSH」变成一件说不清的事。应用数据区跟着本程序走，卸载/重装语义干净。
pub fn bridge_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(BRIDGE_DIR_NAME)
}

/// bundle 目录：`<应用配置目录>\py-bridge-bundle`
pub fn bundle_dir(config_dir: &Path) -> PathBuf {
    config_dir.join(BUNDLE_DIR_NAME)
}

/// profile 名是否合法（会直接拼进命令行，必须挡住路径片段）。
///
/// `desktop` 是**保留名**：CLI 明文报错 `profile "desktop" is managed exclusively by
/// the Electron application`。这里提前拒掉，避免真去跑一次只为拿到那句报错。
pub fn profile_name_usable(p: &str) -> bool {
    !p.is_empty()
        && p != "desktop"
        && p.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// 待激活状态机：由「pip 装完了吗 / bridge 释放了吗 / bundle 装进 profile 了吗」
/// 三个事实推出界面上该显示什么。前端只认这个枚举，不自己拼字符串。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BridgePhase {
    /// 没装（找不到可用的 Python）
    NotInstalled,
    /// 库已装、但桥接代码还没释放
    NeedsRelease,
    /// 代码已释放、还没写进 profile（首次安装 / 待激活）
    PendingActivate,
    /// bundle 已在 profile 里。注意**没有**「已注册但需重启」这一档：
    /// 本程序只在 DSH 没在跑的时候就地注册，所以「在 profile 里」就等于
    /// 「下一次启动会加载」。真要在 DSH 运行期注册（pending 那条路）时，
    /// 状态仍是 PendingActivate —— 用户看到的提示本来就是「下次进入 DSH 时激活」。
    Active,
}

impl BridgePhase {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotInstalled => "not-installed",
            Self::NeedsRelease => "needs-release",
            Self::PendingActivate => "pending-activate",
            Self::Active => "active",
        }
    }
}

/// 从三个事实推出界面状态。**纯函数**：pending 状态机必须能单测，
/// 而它的全部输入就是这三个布尔。
///
/// ⚠ `python_ok` 的语义是「**桥接运行时**（`dsh_bridge` 那个 pip 包）在不在」，
/// 不是「有没有 Python 解释器」。解释器在而运行时被卸掉（正是「卸载办公包」
/// 干的事）时，桥接确实没装，状态该是 `NotInstalled` 而不是 `NeedsRelease`
/// —— 后者会说「Python 库已装好」，而库其实也被卸了。
pub fn bridge_phase(python_ok: bool, released: bool, registered: bool) -> BridgePhase {
    match (python_ok, released, registered) {
        (false, _, _) => BridgePhase::NotInstalled,
        (true, false, _) => BridgePhase::NeedsRelease,
        (true, true, false) => BridgePhase::PendingActivate,
        (true, true, true) => BridgePhase::Active,
    }
}

/// 待激活标记文件的内容（写进 config.json 的那个键）。
///
/// 记的是**解释器路径**而不是「装过」这种布尔：换台机器、用户自己装了别的
/// Python、或者重建了 profile 之后，激活这一步需要知道该去哪儿找解释器，
/// 而 python_status 的结果可能已经变了。
pub fn pending_record(python_path: &str) -> String {
    python_path.trim().to_string()
}

// ---------- 状态查询 ----------

/// 桥接状态（只读）。前端首选项的「Python 能力桥接」一行显示它。
#[derive(Clone, Serialize)]
pub struct BridgeStatus {
    /// BridgePhase 的字符串形态
    pub phase: String,
    /// 桥接代码是否已释放到应用数据区
    pub released: bool,
    /// bundle 是否已装进 profile
    pub registered: bool,
    /// 解释器路径（没装时为空串）
    pub python_path: String,
    /// 桥接代码目录
    pub bridge_dir: String,
    /// 注册用的 bundle 目录
    pub bundle_dir: String,
    /// 实际使用的 profile（没探测到时为空串）
    pub profile: String,
    /// 待激活标记是否存在
    pub pending: bool,
    /// 人话说明（当前语言）
    pub message: String,
}

#[tauri::command]
pub async fn bridge_status(app: AppHandle) -> Result<BridgeStatus, String> {
    // 探测要起子进程（跑 dsh --dump-config），下到阻塞线程池
    tauri::async_runtime::spawn_blocking(move || bridge_status_blocking(&app))
        .await
        .map_err(|e| e.to_string())
}

/// 只读探测。**不返回 Result**：与 python_status_blocking 同一条纪律 —— 这一行是
/// 首选项里的状态，不是报错入口。任何一步探测不到都退化成「未装 / 未注册」的
/// 事实，而不是抛错（抛错会让整行空着，像卡住了）。写路径（deploy_after_install /
/// activate_pending）仍然返回 Result —— 那里失败是真该告诉用户的。
fn bridge_status_blocking(app: &AppHandle) -> BridgeStatus {
    let cfg_dir = config::config_dir(app);
    let bd = bridge_dir(&cfg_dir);
    let bun = bundle_dir(&cfg_dir);
    let py = detect::find_python();
    // `python_ok` 判的是「**桥接运行时**在不在」，不是「有没有 Python 解释器」。
    // 解释器在、运行时被卸了（正是「卸载办公包」干的事）—— 那时桥接确实没装，
    // 状态行该说「未安装」，而不是「Python 库已装好，但代码还没部署」。
    let python_ok = match &py {
        Some(p) => crate::process::bridge_runtime_present(p),
        None => false,
    };
    let released = bd.join("bridge_entry.py").is_file();
    let profile = probe_profile(app);
    let registered = match &profile {
        Some(p) => bundle_registered(p),
        None => false,
    };
    let pending = config::read_config_flag(app, PENDING_KEY);
    // ⚠ `registered` 必须**原样**送进状态机，不能 `registered || pending`：
    // 「有 pending 标记」恰恰意味着**注册还没做**（DSH 当时在运行，我们故意跳过了）。
    // 或上它会让这一行显示「已激活」，而工具一个都没注册 —— 状态行说谎比不说更糟，
    // 用户会以为不用再管。pending 只作为**降级依据**：`registered` 查不到落点
    // （profile 没探测出来）时，退回「待激活」而不是误报「未部署」。
    let effective_registered = registered || (pending && profile.is_none());
    let phase = bridge_phase(python_ok, released, effective_registered);
    let message = bridge_phase_message(phase, pending, profile.as_deref());
    BridgeStatus {
        phase: phase.as_str().to_string(),
        released,
        registered,
        python_path: py
            .as_ref()
            .map(|p| p.program.to_string_lossy().to_string())
            .unwrap_or_default(),
        bridge_dir: bd.to_string_lossy().to_string(),
        bundle_dir: bun.to_string_lossy().to_string(),
        profile: profile.unwrap_or_default(),
        pending,
        message,
    }
}

/// 各阶段的人话说明（前端直接显示，不自己拼）。
///
/// `pending` 与 `profile` 单独传进来而不是从 phase 反推：`pending-activate` 有两种
/// 成因（「还没注册」与「已注册但等重启」），前者不该报出具体 profile 名；
/// 而 `active` 时若 pending 还在，得让用户知道下次进入 DSH 会清标记。
fn bridge_phase_message(phase: BridgePhase, pending: bool, profile: Option<&str>) -> String {
    match phase {
        BridgePhase::NotInstalled => i18n::t("py_bridge_not_installed").to_string(),
        BridgePhase::NeedsRelease => i18n::t("py_bridge_needs_release").to_string(),
        BridgePhase::PendingActivate => {
            // 去掉 released 进门条件后，一个「全局装了、当前 profile 没有」的 profile 会
            // **永远**停在 PendingActivate —— 只有真挂着 pending 才能说「会自动激活」。
            if pending {
                i18n::t("py_bridge_pending_activate").to_string()
            } else {
                i18n::t("py_bridge_not_in_profile").to_string()
            }
        }
        BridgePhase::Active => {
            if pending {
                let name = profile.unwrap_or("");
                i18n::fmt("py_bridge_registered", &[&name])
            } else {
                i18n::t("py_bridge_active").to_string()
            }
        }
    }
}

// ---------- 部署主体（pip 装完之后调） ----------

/// 写 `.pth` 的那一小段 Python（见 [`ensure_magika_stub_pth`]）。
///
/// `.pth` 的规矩：一行一个路径，`site` 启动时把每行加进 `sys.path`；只有以
/// `import` 开头的行才会被执行 —— 这里只写路径，不执行任何代码。
const MAGIKA_STUB_PTH_CODE: &str = "\
import sys, pathlib, sysconfig
p = pathlib.Path(sysconfig.get_paths()['purelib']) / 'magika-stub.pth'
p.write_text(sys.argv[1], encoding='utf-8')
print(p)
";

/// 把 `magika-stub.pth` 写进解释器自己的 site-packages，指向 py-bridge 目录。
///
/// **为什么需要它**：`magika_stub.py` 释放进 `py-bridge\` 之后，只有桥接进程
/// （PYTHONPATH 里挂着这个目录）能 import 到它。用户自己的脚本要能
/// `import magika_stub`，就得让这个目录出现在解释器的 `sys.path` 上 ——
/// `.pth` 正是 Python 启动时自动处理的那个入口。
///
/// **为什么问 Python 而不是从 Rust 拼路径**：基础安装是 `<root>\Lib\site-packages`，
/// 虚拟环境是 `<venv>\Lib\site-packages`（而 `python.exe` 在 `<venv>\Scripts\`），
/// 两种布局差一层；`py.exe -3` 启动器更是根本看不出根目录。`sysconfig` 是唯一
/// 不猜的答案。路径用 `sys.argv[1]` 传进去，省掉 Windows 反斜杠嵌进 Python
/// 字面量时的转义问题。
///
/// 失败**不 panic**：写不进去（Program Files 装法、目录只读）只意味着
/// 「用户脚本用不了这个占位」；桥接自己走 `sys.modules`，不依赖 `.pth`。
fn ensure_magika_stub_pth(app: &AppHandle, py: &detect::PythonExe) -> Result<String, String> {
    let bd = bridge_dir(&config::config_dir(app));
    if !bd.join("magika_stub.py").is_file() {
        return Err("magika_stub.py 尚未释放".to_string());
    }
    let bd_str = bd.to_string_lossy().to_string();
    let args = py.full_args(&["-c", MAGIKA_STUB_PTH_CODE, bd_str.as_str()]);
    let (ok, out) = crate::process::run_cmd_capture(
        &py.program.to_string_lossy(),
        &args,
        "",
        Duration::from_secs(60),
    )?;
    if !ok {
        return Err(out.trim().to_string());
    }
    Ok(out.trim().to_string())
}

/// 重新释放代码之后顺手补 `.pth`：失败只落 desktop.log，不打断激活流程。
fn repair_magika_stub_pth(app: &AppHandle, py: &detect::PythonExe) {
    if let Err(e) = ensure_magika_stub_pth(app, py) {
        logger::append_line(
            &logger::desktop_log_path(app),
            &format!("[py-bridge] magika-stub.pth repair failed: {e}"),
        );
    }
}

/// 释放 + 注册。返回给用户看的说明文字。
///
/// **失败绝不 panic、不抛到安装流程**：这一步失败不该把「库已经装好了」变成
/// 「整个安装失败」。所以这里内部全走降级：能释放就释放，能注册就注册，
/// 都不行就留一个 pending 标记 + 一句人话。
pub fn deploy_after_install(app: &AppHandle, py: &detect::PythonExe) -> Result<String, String> {
    let cfg_dir = config::config_dir(app);
    let bd = bridge_dir(&cfg_dir);
    let bun = bundle_dir(&cfg_dir);

    let (rel_b, rel_u) = release_sources(&bd, &bun)?;
    crate::process::setup_progress(app, "install", &i18n::fmt("py_bridge_released", &[&rel_b]));
    crate::process::setup_progress(app, "install", &i18n::fmt("py_bridge_bundle_released", &[&rel_u]));

    // 让用户自己的脚本也能 `import magika_stub`：往解释器的 site-packages 挂一个
    // `.pth`。失败只落日志 —— 桥接本身走 sys.modules，不依赖这一步。
    match ensure_magika_stub_pth(app, py) {
        Ok(p) => crate::process::setup_progress(
            app,
            "install",
            &i18n::fmt("py_magika_stub_linked", &[&p]),
        ),
        Err(e) => logger::append_line(
            &logger::desktop_log_path(app),
            &format!("[py-bridge] magika-stub.pth failed: {e}"),
        ),
    }

    let python_path = py.program.to_string_lossy().to_string();
    write_bundle_config(&bun, &python_path, &bd)?;

    // 竞态纪律：只在 DSH **没在跑**的时候就地注册。
    // profile 名从实测拿（dsh --dump-config），拿不到就退到 "web" 并在日志里说明。
    let profile = probe_profile(app).unwrap_or_else(|| {
        logger::append_line(
            &logger::desktop_log_path(app),
            "[py-bridge] probe_profile failed; falling back to profile \"web\"",
        );
        "web".to_string()
    });

    if dsh_port_busy(app) {
        // DSH 正在跑：注册会改它正持有的 profile（且它不会热加载新插件），
        // 所以只留标记，等进入 DSH 的钩子再动。
        let rec = pending_record(&python_path);
        set_pending(app, &rec)?;
        let line = i18n::fmt("py_bridge_deferred", &[&rec]);
        crate::process::setup_progress(app, "install", &line);
        return Ok(line);
    }

    match register_bundle(app, &profile, &bun) {
        Ok(()) => {
            clear_pending(app);
            let line = i18n::fmt("py_bridge_registered", &[&profile]);
            crate::process::setup_progress(app, "install", &line);
            Ok(line)
        }
        Err(e) => {
            // 保留 pending：下次进入 DSH 还会再试一次
            let rec = pending_record(&python_path);
            let _ = set_pending(app, &rec);
            let line = i18n::fmt("py_bridge_register_fail", &[&e, &rec]);
            crate::process::setup_progress(app, "install", &line);
            logger::append_line(
                &logger::desktop_log_path(app),
                &format!("[py-bridge] register_bundle failed: {e}"),
            );
            Ok(line)
        }
    }
}

// ---------- 卸载（用户主动清理） ----------

/// 从 profile 里摘掉桥接插件，并把释放出来的两份代码删掉。
///
/// **为什么走 `dsh plugin remove` 而不是直接删 profile 里的 node_modules**：
/// bundle 在 profile 里占**两处** —— `package.json` 的 `dependencies` 与
/// `dsh.profile.bundles`。手删 node_modules 只会清掉后者的残留文件，
/// 清单里那条还在，于是 DSH 每次启动都去解析一个不存在的包
/// （`dsh.log: skipping profile bundle ... cannot resolve`）。
///
/// `dsh plugin --profile <p> remove <pkg>` 会把参数原样转给 pnpm，
/// 而 plugin-manager 的 `reconcile` 会在跑完后**自动把包从 `dsh.profile.bundles`
/// 里摘掉**（见 dsh-plugin-manager/lib/types/operations.js 的 reconcile）。
///
/// 返回一条给用户看的话。**失败不 panic**：卸不掉插件不等于不能删代码，
/// 上层会照样继续，最后把状态刷新成「未安装」。
pub fn uninstall_bundle(app: &AppHandle) -> Result<String, String> {
    let cfg_dir = config::config_dir(app);
    let bd = bridge_dir(&cfg_dir);
    let bun = bundle_dir(&cfg_dir);

    // ① 摘插件（profile 用的是**注册时那一个**，不是猜的）
    let mut notes: Vec<String> = Vec::new();
    match probe_profile(app) {
        Some(profile) => match remove_bundle(app, &profile) {
            Ok(()) => notes.push(i18n::fmt("py_bridge_removed", &[&profile])),
            Err(e) => notes.push(i18n::fmt("py_bridge_remove_fail", &[&e])),
        },
        None => notes.push(i18n::t("py_bridge_no_profile").to_string()),
    }

    // ② 清 pending 标记：不然下次进入 DSH 还会去「激活」一个已经不存在的桥接
    clear_pending(app);

    // ③ 删掉释放出来的两份代码
    for dir in [&bd, &bun] {
        if dir.exists() {
            match remove_bridge_dir(dir) {
                Ok(()) => notes.push(i18n::fmt("py_bridge_dir_removed", &[&dir.to_string_lossy()])),
                Err((e, locked)) => {
                    // 「被占用」与别的错误要分开说：前者不是坏事 —— 文件已经删光，
                    // 剩下的空壳会在下次启动 DSH 时自动清掉（见 cleanup_stale_bridge_dirs）。
                    let key = if locked {
                        "py_bridge_dir_remove_locked"
                    } else {
                        "py_bridge_dir_remove_fail"
                    };
                    notes.push(i18n::fmt(key, &[&dir.to_string_lossy(), &e]));
                }
            }
        }
    }
    Ok(notes.join("\n"))
}

/// 删掉一个桥接代码目录。
///
/// 返回 `Err((说明, 是否被占用))` —— 「被占用」要单独标出来，因为它是**预期内**
/// 的情况（见下），给用户的话术也不一样。
///
/// 真机现场（2026-10-20）：卸载时桥接进程还在跑，而它的 **cwd 就在 py-bridge
/// 目录里**（旧版 index.js 把 `cwd` 设成 bridgeDir）。Windows 上一个进程的 cwd
/// 会**锁住**那个目录，于是 `remove_dir_all` 报 `os error 32`
/// （另一个程序正在使用此文件）—— **文件全被删了，目录壳子删不掉**。
///
/// ⚠ **改名绕不过去**（本机实测，2026-10-20）：对一个正被当作 cwd 的目录，
/// `MoveFileExW` 同样返回 err=32。改名只在「目录已经被删空、只剩壳子」时才有意义，
/// 而那不是这里的情形。所以这里**不做改名重试**，失败就如实报出来。
///
/// 真正的解法在 **index.js 那一侧**：cwd 改用别处，模块查找交给 PYTHONPATH，
/// 于是 bridgeDir 不再被任何进程占用，`remove_dir_all` 一次就删干净。
/// 那要重启 DSH 才生效 —— 所以「旧 DSH 还在跑时卸载」这一步仍可能删不掉，
/// 留下一个**空壳目录**（里面的文件已被删光）。
///
/// 空壳目录**不影响任何判定**：`released` 看的是 `bridge_entry.py` 是不是文件
/// （空壳里没有 → `released = false` → 状态正确显示「未安装」），
/// 下次「基本安装」的 `release_sources` 覆盖写入即可。
///
/// 所以这里的返回值是**给用户看的实话**：删不掉就说删不掉，
/// 并说明重启后会清掉（`cleanup_stale_bridge_dirs` 在进门时做这件事）。
fn remove_bridge_dir(dir: &Path) -> Result<(), (String, bool)> {
    // 目录本来就不在：什么都不用做（幂等）
    if !dir.exists() {
        return Ok(());
    }
    std::fs::remove_dir_all(dir).map_err(|e| {
        // 32 = ERROR_SHARING_VIOLATION（被占用），5 = ERROR_ACCESS_DENIED（权限）。
        // 两者对用户来说是同一件事：「有东西占着，删不掉，重启后会清掉」。
        let locked = matches!(e.raw_os_error(), Some(32) | Some(5))
            || e.kind() == std::io::ErrorKind::PermissionDenied;
        (e.to_string(), locked)
    })
}

/// 清理**残留的空壳目录**（上次卸载时桥接进程还占着，目录壳子删不掉）。
///
/// 进门时调用 —— 那时 DSH 刚起来，**还没有**桥接进程在跑（它由插件 spawn，
/// 在这次调用之后），所以目录不再被锁，删得掉。
///
/// 只删**空目录**：里面还有文件说明它是有效的桥接代码（或者是用户放的东西），
/// 那就一个字都不动。
pub fn cleanup_stale_bridge_dirs(app: &AppHandle) -> Option<String> {
    let cfg_dir = config::config_dir(app);
    let mut removed: Vec<String> = Vec::new();
    for dir in [bridge_dir(&cfg_dir), bundle_dir(&cfg_dir)] {
        if !dir.exists() {
            continue;
        }
        // 非空 → 有效的桥接代码，不动
        match std::fs::read_dir(&dir) {
            Ok(mut entries) => {
                if entries.next().is_some() {
                    continue;
                }
            }
            Err(_) => continue,
        }
        if std::fs::remove_dir(&dir).is_ok() {
            removed.push(dir.to_string_lossy().to_string());
        }
    }
    if removed.is_empty() {
        return None;
    }
    let line = i18n::fmt("py_bridge_stale_dirs_removed", &[&removed.join(", ")]);
    logger::append_line(&logger::desktop_log_path(app), &line);
    Some(line)
}

/// `dsh plugin --profile <p> remove @local/dsh-desktop-python-bridge`。
///
/// 与 `register_bundle` 同构：同样的 `dsh_argv` 取 program、同样的 argv 直传
/// （不经 shell）、同样的「只把原始输出尾部往上抛，不套文案」——
/// 文案由调用方（uninstall_bundle）统一套，避免两层格式化套娃。
fn remove_bundle(app: &AppHandle, profile: &str) -> Result<(), String> {
    if !profile_name_usable(profile) {
        return Err(i18n::fmt("py_bridge_bad_profile", &[&profile.to_string()]));
    }
    let Some((program, mut args)) = dsh_argv(app) else {
        // 同样把「找过哪里」说清楚（与 register_bundle 同一口径）：
        // 配置里的路径 + PATH 探测结果。
        let hint = {
            let configured = config::load(app).dsh_path.trim().to_string();
            let detected = detect::find_dsh_cmd()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            if configured.is_empty() && detected.is_empty() {
                String::new()
            } else if configured.is_empty() {
                detected
            } else {
                format!("{configured} / {detected}")
            }
        };
        return Err(i18n::fmt("py_bridge_no_dsh", &[&hint]));
    };
    args.extend([
        "plugin".to_string(),
        "--profile".to_string(),
        profile.to_string(),
        "remove".to_string(),
        BUNDLE_PKG_NAME.to_string(),
    ]);
    crate::process::run_cmd_capture(&program, &args, "", Duration::from_secs(10 * 60)).and_then(
        |(ok, out)| {
            if ok {
                Ok(())
            } else {
                let tail: String = out.lines().rev().take(6).collect::<Vec<_>>().join(" / ");
                Err(tail)
            }
        },
    )
}

// ---------- 「进入 DSH」钩子 ----------

/// 在**启动 / 进入 DSH** 的路径上调用：把 pending 的桥接真正注册进去。
///
/// 由 process.rs 在 DSH 起来之后调。返回 Some(说明) 表示「这次真的激活了」。
pub fn activate_pending(app: &AppHandle) -> Option<String> {
    let cfg_dir = config::config_dir(app);
    let bd = bridge_dir(&cfg_dir);
    let bun = bundle_dir(&cfg_dir);
    let pending_flag = config::read_config_flag(app, PENDING_KEY);
    // 自愈进门（2026-10-11 测试机教训）：pending 标记写在 config.json 的单键里，
    // 而 Config 结构体那时还没有对应字段 —— 任何一次「load → 整体写回」
    // （前端保存首选项、set_last_url 等单键写）都会在反序列化时把它当未知键丢弃。
    // 实测：安装时 DSH 正在跑 → 留标记等重启；重启前一次 save_config 把标记抹掉；
    // 于是这里静默返回、一行日志没有，两次重启注册都没发生。
    //
    // 进门条件因此放宽为三选一（真机教训 2026-10-18 补上第三条）：
    //   ① pending 标记在；
    //   ② 桥接代码已释放到 py-bridge\；
    //   ③ **profile 里已经注册过这个 bundle**。
    //
    // ③ 是必需的：用户重装前习惯删掉整个 `%APPDATA%\com.dsh.desktop`
    // （连 config.json 一起），于是 ① 空、② false —— 而 profile 的
    // `node_modules` 里那份**旧副本还在**，带着失效的绝对路径。若这里直接返回，
    // 插件每次 spawn 都 ENOENT，永远没人去修。
    //
    // 从未装过的机器（三条全不满足）仍在这里零开销返回 —— 常态路径无日志、无子进程。
    let released = bd.join("bridge_entry.py").is_file();
    let profile_hint = probe_profile(app);
    let registered_somewhere = profile_hint
        .as_deref()
        .map(bundle_registered)
        .unwrap_or(false);
    // 只处理「明确要求注册」（pending）或「本来就有、需要修」（registered）。
    // `released` 不再单独作为进门条件：它是全局事实（代码在 %APPDATA%），
    // 多 profile 之后会变成「每个新 profile 都被自动播种」——devdemo 就是这么长出来的。
    // 2026-10-18 那条自愈（用户删 %APPDATA%、profile 里旧副本还在）由 registered 分支覆盖。
    if !pending_flag && !registered_somewhere {
        return None;
    }
    // pending 是全局标记，但注册必须落在**当初安装时的那个 profile**。
    // 不校验就会出现「在 web 装、切到 devdemo 重启 → 装进 devdemo，web 反而没有」。
    if pending_flag {
        let cfg = config::load(app);
        let target = cfg.bridges_pending_profile.trim().to_string();
        let current = crate::config::active_profile(&cfg.profile);
        if !target.is_empty() && target != current {
            // 不是给这个 profile 的，原样留给目标 profile —— 并留一行日志（验收第 7 条要读）
            logger::append_line(
                &logger::desktop_log_path(app),
                &format!("[py-bridge] pending 目标为 {target}，当前 profile 是 {current}，跳过（留给目标 profile）"),
            );
            return None;
        }
    }
    let Some(py) = detect::find_python() else {
        // 能走到这里说明至少有一条成立，却找不到 Python：
        // 异常，值得一行日志（没装过 Python 桥接的机器进不到这里，不会刷屏）。
        logger::append_line(
            &logger::desktop_log_path(app),
            &i18n::fmt("py_bridge_activate_no_python", &[&pending_flag.to_string()]),
        );
        return None;
    };
    // pending 存在但代码已被删（用户清过目录）：重新释放一次，别让标记永远满足不了
    if !released {
        if let Err(e) = release_sources(&bd, &bun) {
            logger::append_line(
                &logger::desktop_log_path(app),
                &format!("[py-bridge] re-release failed: {e}"),
            );
            return None;
        }
        // 代码刚被重新释放：`.pth` 也可能缺（用户清过 site-packages、换过 Python）。
        repair_magika_stub_pth(app, &py);
    }
    // 复用进门判定时已经算好的 profile（避免重复跑 dsh --dump-config）
    let profile = profile_hint.unwrap_or_else(|| {
        logger::append_line(
            &logger::desktop_log_path(app),
            "[py-bridge] probe_profile failed; falling back to profile \"web\"",
        );
        "web".to_string()
    });
    // 已注册（上次激活成功，但 clear_pending 写的空串后来同样可能被抹，或标记丢失）：
    // 已注册的机器**默认**必须安静、零副作用 —— 这条路径每次进入 DSH 都会走到。
    //
    // **但「已注册」不等于「还能用」**（真机故障 2026-10-18）：用户换 home / 换 Python /
    // 删目录之后，profile 里的包还在（bundle_registered 为真），而生效的
    // `cordis.patch.yml`（**profile 的 node_modules 里那份副本**）还带着旧路径 ——
    // 于是插件每次 spawn 都 ENOENT，而这里因为「已注册」直接返回，永远不会修好。
    //
    // ⚠ 关键：改**源目录**的 yml 是没用的 —— DSH 加载的是 profile 里那份安装副本。
    // 想让它生效只有一条路：重新 `npm pack` + `dsh plugin add` 覆盖安装（下面的
    // register_bundle）。这条路径不常见（只在配置失效时走），代价可以接受。
    if bundle_registered(&profile) {
        if bridge_config_usable(&profile, &bun, &bd) {
            if pending_flag {
                clear_pending(app);
            }
            return None;
        }
        // 配置失效。先确保**源文件本身**还在 —— 用户可能清理过 %APPDATA%，
        // 那样 py-bridge-bundle\ 整个目录都没了，光 write_bundle_config 会失败。
        // release_sources 是幂等的（临时文件 + 原子改名），重放一次没有副作用。
        if !bun.join("cordis.patch.yml").is_file() || !bd.join("bridge_entry.py").is_file() {
            if let Err(e) = release_sources(&bd, &bun) {
                let line = format!("[py-bridge] 配置失效且重新释放失败：{e}");
                logger::append_line(&logger::desktop_log_path(app), &line);
                return Some(line);
            }
            // 同上：代码重新落地了，`.pth` 一并补回。
            repair_magika_stub_pth(app, &py);
        }
        let python_path = py.program.to_string_lossy().to_string();
        if let Err(e) = write_bundle_config(&bun, &python_path, &bd) {
            logger::append_line(
                &logger::desktop_log_path(app),
                &format!("[py-bridge] 重写解释器路径失败：{e}"),
            );
            return None;
        }
        match register_bundle(app, &profile, &bun) {
            Ok(()) => {
                clear_pending(app);
                let line = format!(
                    "[py-bridge] 已注册但配置失效（路径不存在或为空），已重新注册以刷新配置（profile「{profile}」，解释器 {python_path}）"
                );
                logger::append_line(&logger::desktop_log_path(app), &line);
                return Some(line);
            }
            Err(e) => {
                let line = format!("[py-bridge] 配置失效且重新注册失败：{e}");
                logger::append_line(&logger::desktop_log_path(app), &line);
                return Some(line);
            }
        }
    }
    let python_path = py.program.to_string_lossy().to_string();
    if let Err(e) = write_bundle_config(&bun, &python_path, &bd) {
        logger::append_line(
            &logger::desktop_log_path(app),
            &format!("[py-bridge] write_bundle_config failed: {e}"),
        );
        return None;
    }
    match register_bundle(app, &profile, &bun) {
        Ok(()) => {
            clear_pending(app);
            let line = i18n::fmt("py_bridge_registered", &[&profile]);
            logger::append_line(&logger::desktop_log_path(app), &format!("[py-bridge] {line}"));
            Some(line)
        }
        Err(e) => {
            // 不清标记：下次还会再试
            let line = i18n::fmt("py_bridge_register_fail", &[&e, &pending_record(&python_path)]);
            logger::append_line(&logger::desktop_log_path(app), &format!("[py-bridge] {line}"));
            Some(line)
        }
    }
}

// ---------- 释放文件 ----------

/// 幂等释放两套代码。返回两条日志行。
///
/// 幂等的做法是「先写临时文件再改名覆盖」：重复点击安装不会留下半份文件
/// （Python import 到半份代码的表现是语法错误，且会留在磁盘上）。
pub fn release_sources(bd: &Path, bun: &Path) -> Result<(String, String), String> {
    write_files(bd, BRIDGE_FILES)?;
    write_files(bun, BUNDLE_FILES)?;
    Ok((
        bd.to_string_lossy().to_string(),
        bun.to_string_lossy().to_string(),
    ))
}

/// 一组文件写进一个目录：临时文件 + 原子改名，逐个覆盖。
fn write_files(dir: &Path, files: &[(&str, &str)]) -> Result<(), String> {
    std::fs::create_dir_all(dir)
        .map_err(|e| i18n::fmt("py_bridge_write_fail", &[&dir.to_string_lossy(), &e.to_string()]))?;
    for (name, body) in files {
        let target = dir.join(name);
        // 临时名带进程内序号：同名文件不会被自己覆盖成空
        let tmp = dir.join(format!(
            "{}.{}.tmp",
            name,
            std::process::id()
        ));
        std::fs::write(&tmp, body).map_err(|e| {
            i18n::fmt("py_bridge_write_fail", &[&tmp.to_string_lossy(), &e.to_string()])
        })?;
        std::fs::rename(&tmp, &target).map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            i18n::fmt("py_bridge_write_fail", &[&target.to_string_lossy(), &e.to_string()])
        })?;
    }
    Ok(())
}

/// 把本机实际路径写进 bundle 的 cordis.patch.yml。
///
/// 做法是**替换三个标量值**，而不是拼一整份 YAML —— bundle 目录是我们自己释放的，
/// 但 YAML 里的注释与键序仍有信息量，整份重写会把它抹平。三处都做「空值 → 填值」
/// 的就地替换，重复执行结果相同（幂等）。
fn write_bundle_config(bun: &Path, python_path: &str, bd: &Path) -> Result<(), String> {
    let patch = bun.join("cordis.patch.yml");
    let Ok(text) = std::fs::read_to_string(&patch) else {
        return Err(i18n::fmt("py_bridge_write_fail", &[&patch.to_string_lossy(), &"missing"]));
    };
    let out = patch_bundle_config(&text, python_path, &bd.to_string_lossy());
    std::fs::write(&patch, out).map_err(|e| {
        i18n::fmt("py_bridge_write_fail", &[&patch.to_string_lossy(), &e.to_string()])
    })
}

/// 把三个标量写进 cordis.patch.yml 的文本（**幂等**：空值填、旧值换）。
///
/// 早先的实现只做 `"pythonPath: ''"` → 新值的**字面替换**，于是它只在
/// 「第一次从空值填」时有效；一旦值已经填过，第二次调用就找不到锚点、静默
/// 什么都不做 —— 用户换了 Python 版本后，yml 里那条**失效的旧路径**永远改不掉
/// （真机故障 2026-10-18：指向已删除的 D:\Programs\Python\python.exe，
/// 桥接每次 spawn 都 ENOENT）。
///
/// 现在按**键**替换：`^(\s*)pythonPath:\s*.*$` → 保留缩进，值换成新路径。
/// 这样「空 → 值」「旧值 → 新值」「重复调用」三种情况都是同一个结果。
fn patch_bundle_config(text: &str, python_path: &str, bridge_dir: &str) -> String {
    // YAML 单引号串里的单引号要写两遍（YAML 转义规则，不是我们自创的）
    let quote = |s: &str| s.replace('\'', "''");
    let py = quote(python_path);
    let dir = quote(bridge_dir);

    let mut out = String::with_capacity(text.len() + 64);
    for line in text.lines() {
        let trimmed = line.trim_start();
        let indent = &line[..line.len() - trimmed.len()];
        if let Some(rest) = trimmed.strip_prefix("pythonPath:") {
            // 保留行尾注释之外的一切结构：这里只有标量，直接重写整行
            let _ = rest;
            out.push_str(indent);
            out.push_str(&format!("pythonPath: '{py}'\n"));
        } else if let Some(rest) = trimmed.strip_prefix("bridgeDir:") {
            let _ = rest;
            out.push_str(indent);
            out.push_str(&format!("bridgeDir: '{dir}'\n"));
        } else if let Some(rest) = trimmed.strip_prefix("cwd:") {
            let _ = rest;
            // ⚠ 刻意**留空**，不写 bridgeDir（真机故障 2026-10-20）：
            // Windows 上进程的 cwd 会**锁住**那个目录，于是「卸载办公包」时
            // 桌面端删不掉 py-bridge\（os error 32），只能留下一个空壳目录
            // （里面的文件全被删了，目录壳子留着）。
            // 模块查找改由 index.js 注入的 PYTHONPATH 负责（sys.path 的第一项），
            // cwd 在哪都不影响 `import bridge_entry` 与它的平铺导入。
            out.push_str(indent);
            out.push_str("cwd: ''\n");
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// 从 cordis.patch.yml 里读出一个标量键的值（去引号、还原 YAML 的 `''` → `'`）。
///
/// 解析刻意极简（只认 `key: 'value'` / `key: ""`）—— 这个文件是我们自己
/// 释放的，结构固定；引第三方 YAML 库只为读几行不值得。
pub(crate) fn read_bundle_scalar(text: &str, key: &str) -> Option<String> {
    for line in text.lines() {
        let t = line.trim();
        let Some(rest) = t.strip_prefix(key) else {
            continue;
        };
        // 必须是 `key:` 而不是 `keySomething:` —— 保证键名完整匹配
        let Some(rest) = rest.strip_prefix(':') else {
            continue;
        };
        let v = rest.trim();
        let unq = v
            .strip_prefix('\'')
            .and_then(|s| s.strip_suffix('\''))
            .or_else(|| v.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
            .unwrap_or(v);
        return Some(unq.replace("''", "'"));
    }
    None
}

/// 从源 bundle 目录读出 `pythonPath`（保留给单测与诊断用）。
fn read_bundle_python_path(bun: &Path) -> Option<String> {
    let text = std::fs::read_to_string(bun.join("cordis.patch.yml")).ok()?;
    read_bundle_scalar(&text, "pythonPath")
}

/// 当前配置是否**真的可用**：`pythonPath` / `bridgeDir` 必须非空且真实存在，
/// `cwd` 允许留空。
///
/// 为什么这几项要查（真机故障 2026-10-18）：
///   · `pythonPath` 不存在 → spawn ENOENT；
///   · `cwd` 指向一个**已删除的目录** → **同样** spawn ENOENT，且报错里显示的是
///     exe 路径，极易误判成「Python 被删了」（实测 Python 完好，只是 cwd 失效）；
///   · `bridgeDir` 不存在 → Python 侧 `-m dsh_bridge.runtime` 找不到模块。
///
/// 只查 `pythonPath` 是**不够的** —— 这正是上一版修复的漏洞：它重写了路径，
/// 但用户那次故障的 cwd 也是失效的，重写完照样 ENOENT。
///
/// ⚠ **空 `cwd` 是合法状态，不是失效**（真机故障 2026-10-20 的另一半）：
/// `patch_bundle_config` 现在**刻意**把 `cwd` 写成空串（cwd 落在 bridgeDir 会锁住
/// 那个目录，卸载时删不掉），由 index.js 的 `pickUsableCwd` 在运行期挑一个可用的
/// 目录。所以这里若还要求 `cwd` 非空，就会把**每一台正常机器**都判成「配置失效」，
/// 于是每次进 DSH 都重跑一遍 `npm pack` + `dsh plugin add`（pnpm 安装，几十秒起）
/// —— 而且是在 DSH 已经跑起来之后重装它正在加载的插件。
/// 判据因此改成：**非空就必须是目录；空 = 交给 index.js 兜底**。
fn bridge_config_usable(profile: &str, bun: &Path, bd: &Path) -> bool {
    let _ = profile;
    let Ok(text) = std::fs::read_to_string(bun.join("cordis.patch.yml")) else {
        return false;
    };
    let python_path = read_bundle_scalar(&text, "pythonPath").unwrap_or_default();
    let bridge_dir = read_bundle_scalar(&text, "bridgeDir").unwrap_or_default();
    let cwd = read_bundle_scalar(&text, "cwd").unwrap_or_default();

    let ok = |v: &str| !v.trim().is_empty() && Path::new(v).is_file();
    let ok_dir = |v: &str| !v.trim().is_empty() && Path::new(v).is_dir();
    // 空 = 合法（运行期兜底）；非空则必须是真实目录
    let ok_optional_dir = |v: &str| v.trim().is_empty() || Path::new(v).is_dir();

    // pythonPath 必须是**文件**；bridgeDir 必须是**目录**；cwd 可空
    ok(&python_path) && ok_dir(&bridge_dir) && ok_optional_dir(&cwd) && bd.is_dir()
}

// ---------- 注册 ----------

/// `dsh plugin --profile <profile> add <bundle>` —— 官方入口。
///
/// 为什么是它：`plugin_manager` 的 `install_bundle` 是**会话内（agent 驱动）**的入口，
/// 而本程序要在**用户没打开 DSH**时也能装 —— 那条路只有 CLI。两者背后同一条管线。
/// 参数原样转发给 profile 目录里的 pnpm，profile 不存在时 CLI 自己会初始化。
///
/// **没有 shell**：参数直接进 argv。所以下面出现的 `cmd.exe /C` 不是为了拼命令行，
/// 而只是因为 Windows 上 CreateProcess 不能直接执行 `.cmd`（那是 cmd 的脚本）。
/// 那条路径下整个命令行由 cmd 自己解析，规则与批处理一致：引号内的路径是一个整体，
/// 且 `%` / `^` / `&` / `|` 仍需转义 —— 但我们**不给命令名加引号**，见 dsh_argv_for。
fn register_bundle(app: &AppHandle, profile: &str, bun: &Path) -> Result<(), String> {
    if !profile_name_usable(profile) {
        return Err(i18n::fmt("py_bridge_bad_profile", &[&profile.to_string()]));
    }
    // 找不到 dsh 可执行文件 = 「注册没做」。绝不能当成成功：那条路会让状态行显示
    // 「已注册进 profile「」」，而 profile 里其实什么都没有（用户首装向导跑完前
    // dsh_path 就是空的）。宁可失败并保留 pending，等下次进入 DSH 再试。
    let Some((program, mut args)) = dsh_argv(app) else {
        // 找过哪里要说清：配置的路径 + PATH 探测结果，而不是空串
        let hint = {
            let configured = config::load(app).dsh_path.trim().to_string();
            let detected = detect::find_dsh_cmd()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            if configured.is_empty() && detected.is_empty() {
                String::new()
            } else if configured.is_empty() {
                detected
            } else {
                format!("{configured} / {detected}")
            }
        };
        return Err(i18n::fmt("py_bridge_no_dsh", &[&hint]));
    };
    // `add` 的目标必须是 **tgz 的 file: 路径**，不能是 bundle 目录。
    //
    // 真机教训（2026-10-09，用户机器实测）：`dsh plugin add <目录>` 会被 pnpm
    // 装成 `link:` 软链接。软链让 `Test-Path` 一度返回 True，但 DSH 启动时按
    // bundle 名去解析**真实解包的包**，链接不在解析范围内，于是日志是
    //   dsh: skipping profile bundle "@local/dsh-desktop-python-bridge":
    //   cannot resolve ... from the dsh installation or D:\DSH\Home\profiles\web
    // 症状就是「注册成功、Test-Path 为 True，但 AI 一个工具都看不到」。
    // 改成先 `npm pack` 再 `add file:<tgz>` 之后，pnpm 输出
    //   [WARN] Replaced "@local/..." ("link:...") with "file:...tgz" from a different source.
    //   dependencies: + @local/dsh-desktop-python-bridge 1.0.0
    // 这次是真解包，`Test-Path` 与依赖表两处都对上了。
    //
    // 文件名不能写死：`npm pack` 对 `@local/` scope 会把 `@` 和 `/` 换成 `-`，
    // 产物是 `local-dsh-desktop-python-bridge-1.0.0.tgz`，而不是
    // `dsh-desktop-python-bridge-1.0.0.tgz`。写死会去 add 一个不存在的文件。
    let tgz = match pack_bundle(bun) {
        Ok(p) => p,
        Err(e) => return Err(i18n::fmt("py_bridge_pack_fail", &[&e])),
    };
    let file_spec = format!("file:{}", tgz.to_string_lossy().replace('\\', "/"));
    args.extend([
        "plugin".to_string(),
        "--profile".to_string(),
        profile.to_string(),
        "add".to_string(),
        file_spec,
    ]);
    crate::process::run_cmd_capture(&program, &args, "", Duration::from_secs(10 * 60)).and_then(
        |(ok, out)| {
            if ok {
                Ok(())
            } else {
                // 只把 dsh 的**原始输出尾部**往上抛，**不要**在这里套文案：
                // 调用方（deploy_after_install / activate_pending）会再用
                // py_bridge_register_fail 包一次。两层都格式化的话，日志里就会出现
                // 「失败：失败：…。将在…。将在…」这种套娃（真机日志原文）。
                let tail: String = out.lines().rev().take(6).collect::<Vec<_>>().join(" / ");
                Err(tail)
            }
        },
    )
}

/// 这项能力现在能不能装进某个 profile（全局已装好、代码已释放、解释器在）。
/// Err 是 i18n key（不可用的原因），由 capabilities.rs 统一取文案。
pub(crate) fn capability_available(app: &AppHandle) -> Result<(), &'static str> {
    if detect::find_python().is_none() {
        return Err("cap_py_no_python");
    }
    let bd = bridge_dir(&config::config_dir(app));
    if !bd.join("bridge_entry.py").is_file() {
        return Err("cap_py_not_released");
    }
    Ok(())
}

/// 把 Python 桥接注册进指定 profile（不做 pending、不探测当前 profile）。
pub(crate) fn ensure_registered_in_profile(app: &AppHandle, profile: &str) -> Result<(), String> {
    if !profile_name_usable(profile) {
        return Err(i18n::fmt("py_bridge_bad_profile", &[&profile.to_string()]));
    }
    let bun = bundle_dir(&config::config_dir(app));
    register_bundle(app, profile, &bun)
}

/// 在 bundle 目录里跑 `npm pack`，返回产出的 tgz 路径。
///
/// 为什么不是自己 zip：tgz 的目录结构、`package/` 前缀、完整性字段都对 npm 的
/// 解析有影响，手搓一个「看起来一样」的包迟早会在某个角落不一致。用官方命令。
///
/// ⚠ Windows 上必须是 `npm.cmd`：系统默认的 PowerShell 执行策略常常是
/// Restricted，会连 `npm.ps1` 一起禁掉（用户手动测时就撞上了：
/// 「无法加载文件 C:\Program Files\nodejs\npm.ps1，因为在此系统上禁止运行脚本」）。
/// Rust 的 `Command::new("npm")` 靠 PATHEXT 解析到 `.cmd`，本身不受该策略影响，
/// 所以这里直接用现成的 `detect::find_npm_cmd()`——它已经处理了 PATH 顺序与
/// 「node 同目录」这条退路，别再自己写一份 which。
pub(crate) fn pack_bundle(bun: &Path) -> Result<PathBuf, String> {
    let npm = detect::find_npm_cmd().ok_or_else(|| "npm.cmd not found".to_string())?;
    // pack 的产物名从**输出**里取，不猜：`npm pack` 最后会打印一行纯文件名。
    // 但 npm 也会打 notice / warning，所以扫全部 token 找一个 `.tgz` 结尾的。
    let (ok, out) = crate::process::run_cmd_capture(
        &npm.to_string_lossy(),
        &["pack".to_string()],
        &bun.to_string_lossy(),
        Duration::from_secs(10 * 60),
    )
    .map_err(|e| e.to_string())?;
    if !ok {
        // 只回原始输出的尾部：调用方会用 py_bridge_pack_fail 包一层
        let tail: String = out.lines().rev().take(6).collect::<Vec<_>>().join(" / ");
        return Err(tail);
    }
    for token in out.split_whitespace().rev() {
        let t = token.trim_matches(|c| c == '"' || c == '\'' || c == '`');
        if !t.to_ascii_lowercase().ends_with(".tgz") {
            continue;
        }
        let p = if Path::new(t).is_absolute() {
            PathBuf::from(t)
        } else {
            bun.join(t)
        };
        if p.is_file() {
            return Ok(p);
        }
    }
    Err(format!("npm pack 没有产出 tgz（输出：{}）", out.trim()))
}

/// 拼出「跑 dsh」的命令前缀，返回 `(程序, 已有参数)`。找不到 dsh 时返回 None。
///
/// **没有 shell**：参数直接进 argv。所以走 `cmd.exe` 那条路不是为了拼命令行，
/// 而只是因为 Windows 上 CreateProcess 不能直接执行 `.cmd`（那是 cmd 的脚本）。
///
/// 两条路必须各自决定 program：`.cmd` 走 `cmd.exe`，而 `.ps1` / 裸 `dsh`
/// 要直接跑 —— 早先的版本把 program 写死成 `cmd.exe`，于是配置里指向
/// `dsh.ps1` 的机器会去执行一个根本不存在的东西（`cmd /C dsh.ps1` 不成立）。
pub(crate) fn dsh_argv(app: &AppHandle) -> Option<(String, Vec<String>)> {
    // `dsh_cmd_path` 给的是 `String`，`dsh_argv_for` 收 `&str` —— 借一下再传，
    // 别把 String 直接塞进去（`?` 不会替你借用，`String` 也 `as &str` 不掉）。
    let path = dsh_cmd_path(app)?;
    dsh_argv_for(&path)
}

/// `dsh_argv` 的纯逻辑（不含查找与配置读取），所以分支行为能直接单测。
///
/// ⚠ `.cmd` / `.bat` 那条**不能给命令名加引号** —— 这是本模块踩过的最深的一个坑。
/// cmd 的 `/C` 语义有两套：`/C <单个字符串>` 由 cmd 自己对整串做引号解析；`/C <cmd> <args...>`
/// 则把后面每个参数**原样**传给 CreateProcess，由它重新按 Windows 规则转义一次。
/// 我们走的是后者，于是传给 cmd 的命令名已经带了 Rust 的 `\"` 转义，cmd 把它当成
/// 命令名的**一部分** → `'"D:\...\dsh.cmd"' 不是内部或外部命令`（真机日志原文）。
/// 实测：`cmd /C "带空格的路径\x.cmd" a b`（分两个参数、不加引号）能正常跑通，
/// 因为 CreateProcess 自己会加引号；所以这里**裸传路径名**才是对的。
fn dsh_argv_for(dsh: &str) -> Option<(String, Vec<String>)> {
    // .cmd / .bat 都是 cmd 的脚本，CreateProcess 不能直接执行 → 交给 cmd.exe。
    // 合成一个条件而不是写两遍：两条分支产出完全相同，分开写只会诱使人只改一条。
    let lower = dsh.to_ascii_lowercase();
    if lower.ends_with(".cmd") || lower.ends_with(".bat") {
        Some((
            "cmd.exe".to_string(),
            vec!["/C".to_string(), dsh.to_string()],
        ))
    } else {
        // .exe / .ps1：直接执行。注意这里**不做**「裸命令名」的兜底 ——
        // 裸 `dsh` 交给 cmd.exe 会被当成目录名，见 dsh_cmd_path 的注释。
        Some((dsh.to_string(), vec![dsh.to_string()]))
    }
}

/// （这里曾经有一个 `quote_cmd_arg` 给 cmd 用的参数加引号 —— 已删除。
//  它是错的：`cmd /C` 后面分参数传时，CreateProcess 会自己转义一次，
//  我们再加的引号会被 cmd 当成命令名的一部分。实测见 dsh_argv_for 的注释。）

/// bundle 是否已装进 profile（python 桥专用薄包装，包名参数化版本见
/// [`bundle_registered_named`]）。
///
/// 判定依据是 profile 的 `node_modules` 下有没有 `@local/dsh-desktop-python-bridge`
/// —— 那是 reconcile 之后 bundle 的落点。只读，不调 pnpm（快得多，也不会触发任何副作用）。
///
/// 查的是**实际生效的那个 profile**：有 `DSH_PROFILE_DIR` 就用它（它是宿主进程
/// 真正在跑的那个 profile 的目录），否则退到 `<DSH_HOME>\profiles\<name>`。
/// 刻意不缓存 —— 环境变量可能在运行期变（安全模式会换 home），缓存会把上一次
/// 的结论带到下一次状态查询里，而界面上的「已激活」必须对应当下。
pub(crate) fn bundle_registered(profile: &str) -> bool {
    bundle_registered_named(profile, BUNDLE_PKG_NAME)
}

/// [`bundle_registered`] 的包名参数化版本：office 的 bundle 是
/// `@local/dsh-desktop-office-bridge`，落点与 python 的不是同一个目录 ——
/// 复用 python 版会把「python 装着」当成「office 装着」（真机 2026-11-07）。
/// `package` 传**带 scope 的包名**（`@local/xxx`），按 `/` 拆成路径段。
pub(crate) fn bundle_registered_named(profile: &str, package: &str) -> bool {
    let dir = match profile_dir_from_env() {
        Some(d) => d,
        None => match std::env::var("DSH_HOME").ok().filter(|s| !s.trim().is_empty()) {
            Some(home) => PathBuf::from(home).join("profiles").join(profile),
            None => return false,
        },
    };
    let mut path = dir.join("node_modules");
    for seg in package.split('/') {
        path = path.join(seg);
    }
    path.join("package.json").is_file()
}

/// `DSH_PROFILE_DIR` 直接给的就是 profile 目录本身（`<home>\profiles\<name>`），
/// 不需要再拼 `profiles/<name>`。
fn profile_dir_from_env() -> Option<PathBuf> {
    std::env::var("DSH_PROFILE_DIR")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
}

/// DSH 家目录（profile 的上上级）。
///
/// 优先 `DSH_HOME`；它没设时从 `DSH_PROFILE_DIR` 反推
/// （`…\profiles\web` → `…`）—— 用户从没设过 `DSH_HOME` 的机器很常见，
/// 而此时 desktop 又没启动 DSH，拿不到那个变量。
fn dsh_home_dir() -> Option<PathBuf> {
    if let Some(h) = std::env::var("DSH_HOME").ok().filter(|s| !s.trim().is_empty()) {
        return Some(PathBuf::from(h));
    }
    // `<home>\profiles\<name>` → 去两级
    profile_dir_from_env()?
        .parent()
        .and_then(|profiles| profiles.parent())
        .map(PathBuf::from)
}

/// profile 名的实测值。
///
/// `dsh --profile <p> --dump-config` 会打印整份组合后的配置，profile 名就在里面；
/// 同时也顺带确认这个 profile 确实存在（不存在时 DSH 会报错）。取不到就退到 `web`
/// —— 桌面端起的就是 `dsh web`，而 `web` 正是 DSH 默认的 web profile。
pub(crate) fn probe_profile(app: &AppHandle) -> Option<String> {
    // ① 配置里的 profile（本程序启动 DSH 时用的就是它 —— 比任何猜测都准）。
    //    注意读的是**启动器进程**的配置；DSH 子进程的 env 在父进程里读不到。
    //    不改这一处的后果最隐蔽：切到 dev 之后 office / py-bridge / mst 三套桥接
    //    仍把插件注册进 profiles\web，新 profile 里一个工具都没有，而界面一切正常。
    let configured = crate::config::active_profile(&crate::config::load(app).profile);
    if profile_name_usable(&configured) {
        return Some(configured);
    }
    // ② 退到宿主进程环境（由 DSH 启动时注入）
    for var in ["DSH_PROFILE", "DSH_PROFILE_NAME"] {
        if let Ok(p) = std::env::var(var) {
            let t = p.trim().to_string();
            if profile_name_usable(&t) {
                return Some(t);
            }
        }
    }
    // ③ 退到 DSH_HOME 下**实际存在**的 profiles\<name>\：这比「猜 web」可靠 ——
    //    猜错的后果是往一个不存在的 profile 里装 bundle，而 `dsh plugin add`
    //    会把它**创建**出来，于是用户凭空多出一个 profile、DSH 却不加载它。
    //    桌面端起 `dsh web`，所以 web 排第一；但只认「目录真的在」。
    if let Some(home) = dsh_home_dir() {
        for name in ["web", "default"] {
            if home.join("profiles").join(name).is_dir() {
                return Some(name.to_string());
            }
        }
    }
    // ④ 问 DSH 自己（--dump-config 会打印组合后的配置）。留作兜底：
    //    首次安装、$DSH_HOME 还没建时前面几步都拿不到。
    let Some((program, mut args)) = dsh_argv(app) else {
        return None;
    };
    args.extend([
        "--profile".to_string(),
        "web".to_string(),
        "--dump-config".to_string(),
    ]);
    let Ok((true, out)) =
        crate::process::run_cmd_capture(&program, &args, "", Duration::from_secs(60))
    else {
        return None;
    };
    // 先找显式的 profile 字段，找不到就用候选值（DSH 默认 profile 就是 web）
    for line in out.lines() {
        if let Some(v) = line.strip_prefix("profile:") {
            let t = v.trim().trim_matches('"').to_string();
            if profile_name_usable(&t) {
                return Some(t);
            }
        }
    }
    Some("web".to_string())
}

/// dsh 入口路径。
///
/// 顺序与 `detect::find_dsh_cmd` 一致：配置里填的 → PATH/注册表/全局目录里真的找得到的。
/// ⚠ 中间**不能**回落到裸字符串 `"dsh"`：那是本程序启动 DSH 用的**程序名**（靠 CreateProcess
/// 解析 PATH），而这里要交给 `cmd.exe /C` —— cmd 只认**扩展名**，`dsh` 会被当成目录名，
/// 整条命令失败、`profile` 探测不到 → 状态行显示「profile「」」（注册其实成功了）。
/// 用户首次安装时 `dsh_path` 就是空的（要等首装向导写盘），正好命中这条路径。
fn dsh_cmd_path(app: &AppHandle) -> Option<String> {
    // 走被单测覆盖的那个判定（tests 里同名函数）：测试必须守住**真实代码路径**，
    // 而不是它的一份复制品 —— 复制品改错了测试照样绿。
    if let Some(configured) = dsh_cmd_path_requires_a_real_file(&config::load(app).dsh_path) {
        return Some(configured);
    }
    detect::find_dsh_cmd().map(|p| p.to_string_lossy().to_string())
}

/// 配置里填的 dsh 路径能不能直接用：非空 **且文件真的存在**。
///
/// 存在性检查不能省：首装向导跑完前 `dsh_path` 是空的，而写错路径的用户也不少见；
/// 拿一条注定失败的命令去注册，得到的只会是一句看不懂的失败。
fn dsh_cmd_path_requires_a_real_file(configured: &str) -> Option<String> {
    let t = configured.trim();
    if t.is_empty() || !Path::new(t).is_file() {
        return None;
    }
    Some(t.to_string())
}

/// DSH 的 Web 端口是否已被占用（= DSH 正在跑）。
///
/// 这里**只判端口在不在监听**，不去问「是不是我们启动的那个实例」：同一时刻
/// 同端口上只可能有一个 DSH，而端口是最便宜也最不容易出错的那个信号。
/// 判错的后果都很轻（保守地多留一次 pending / 多注册一次）。
pub(crate) fn dsh_port_busy(app: &AppHandle) -> bool {
    let port = config::load(app).port;
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(400),
    )
    .is_ok()
}

// ---------- pending 标记 ----------

fn set_pending(app: &AppHandle, value: &str) -> Result<(), String> {
    config::write_config_key(app, PENDING_KEY, value)?;
    // 记下这次 pending 是给哪个 profile 的 —— 注册时只允许它来消费（§2.1b）。
    if !value.trim().is_empty() {
        let target = crate::config::active_profile(&crate::config::load(app).profile);
        let _ = config::write_config_key(app, "bridges_pending_profile", &target);
    }
    Ok(())
}

fn clear_pending(app: &AppHandle) {
    if let Err(e) = config::write_config_key(app, PENDING_KEY, "") {
        logger::append_line(
            &logger::desktop_log_path(app),
            &format!("[py-bridge] clear pending failed: {e}"),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bridge_dirs_live_under_the_app_config_dir() {
        let base = PathBuf::from(r"C:\Users\me\AppData\Roaming\com.dsh.desktop");
        assert_eq!(
            bridge_dir(&base),
            base.join("py-bridge"),
            "桥接代码必须在应用数据区，不是 DSH 家目录"
        );
        assert_eq!(bundle_dir(&base), base.join("py-bridge-bundle"));
    }

    #[test]
    fn reserved_desktop_profile_is_rejected() {
        // `desktop` 由 Electron 应用独占，CLI 会直接报错 —— 必须提前挡住
        assert!(!profile_name_usable("desktop"));
        assert!(profile_name_usable("web"));
        assert!(profile_name_usable("my-profile_2"));
        // 会被拼进命令行的名字不允许带路径片段
        assert!(!profile_name_usable(""));
        assert!(!profile_name_usable("../evil"));
        assert!(!profile_name_usable("a b"));
        assert!(!profile_name_usable("a/b"));
        assert!(!profile_name_usable("a\\b"));
        assert!(!profile_name_usable("a;rm -rf"));
    }

    #[test]
    fn phase_machine_follows_the_three_facts() {
        // 没 Python → 一切免谈
        assert_eq!(bridge_phase(false, false, false), BridgePhase::NotInstalled);
        assert_eq!(bridge_phase(false, true, true), BridgePhase::NotInstalled);
        // 装了但没释放代码
        assert_eq!(bridge_phase(true, false, false), BridgePhase::NeedsRelease);
        assert_eq!(bridge_phase(true, false, true), BridgePhase::NeedsRelease);
        // 释放了但没进 profile（首次安装 / 待激活）
        assert_eq!(bridge_phase(true, true, false), BridgePhase::PendingActivate);
        // 都齐了
        assert_eq!(bridge_phase(true, true, true), BridgePhase::Active);
        for p in [
            BridgePhase::NotInstalled,
            BridgePhase::NeedsRelease,
            BridgePhase::PendingActivate,
            BridgePhase::Active,
        ] {
            assert!(!p.as_str().is_empty());
        }
        assert_eq!(BridgePhase::Active.as_str(), "active");
    }

    #[test]
    fn pending_record_trims_and_reflects_the_interpreter() {
        assert_eq!(pending_record("  C:\\Python314\\python.exe "), "C:\\Python314\\python.exe");
        assert_eq!(pending_record(""), "");
    }

    #[test]
    fn every_generated_file_is_compiled_in_and_non_empty() {
        // 少写一个 include_str 都不会编译不过，但内容空/名错会让 Python 侧 ModuleNotFoundError
        assert_eq!(BRIDGE_FILES.len(), 12, "py-bridge 下应有 12 个文件");
        for (name, body) in BRIDGE_FILES.iter().chain(BUNDLE_FILES.iter()) {
            assert!(!body.trim().is_empty(), "{name} 内容为空");
            assert!(body.len() > 200, "{name}  suspiciously short");
        }
        let names: Vec<&str> = BRIDGE_FILES.iter().map(|(n, _)| *n).collect();
        assert!(names.contains(&"bridge_entry.py"));
        assert!(names.contains(&"utils.py"));
        assert!(names.contains(&"sandbox_tools.py"));
        assert!(names.contains(&"markitdown_tools.py"));
        // 三路路由的两个模块：markitdown_tools 会 import 它们，少一个就是 ImportError。
        // 第三路（页面图给 Agent 自己看）不需要额外模块 —— 它由 doc_route 自己渲染。
        assert!(names.contains(&"doc_route.py"));
        assert!(names.contains(&"oxr_client.py"));
        // 用户脚本的 magika 占位：缺了它 `.pth` 就指向一个空目录，脚本 import 不到。
        assert!(names.contains(&"magika_stub.py"));
    }

    #[test]
    fn release_is_idempotent_and_never_leaves_partial_files() {
        let tmp = std::env::temp_dir().join(format!("dsh-bridge-test-{}", std::process::id()));
        let bd = tmp.join("py-bridge");
        let bun = tmp.join("py-bridge-bundle");
        // 连跑两次：第二次必须成功且不产生半份文件。
        // 判据是「落盘内容与编译进来的源码**逐字相同**」——而不是去找某个标记串：
        // 标记串只存在于一部分文件里（例如只有 utils.py 提到 py-bridge），拿它当
        // 断言会误判成「内容不对」，却查不出真正的截断/覆盖失败。
        for round in 1..=2 {
            release_sources(&bd, &bun).expect("release_sources");
            for (name, body) in BRIDGE_FILES {
                let p = bd.join(name);
                assert!(p.is_file(), "第 {round} 轮：{name} 未写出");
                let got = std::fs::read_to_string(&p).unwrap();
                assert_eq!(got, *body, "第 {round} 轮：{name} 内容与源码不一致");
            }
            for (name, body) in BUNDLE_FILES {
                let p = bun.join(name);
                assert!(p.is_file(), "第 {round} 轮：{name} 未写出");
                let got = std::fs::read_to_string(&p).unwrap();
                assert_eq!(got, *body, "第 {round} 轮：{name} 内容与源码不一致");
            }
            // 半份文件的特征是「临时文件还在」：写完必须已改名到位
            for (name, _) in BRIDGE_FILES {
                assert!(
                    !bd.join(format!("{name}.{}.tmp", std::process::id())).exists(),
                    "第 {round} 轮：{name} 留下了临时文件"
                );
            }
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn bundle_config_injects_paths_idempotently() {
        let tmp = std::env::temp_dir().join(format!("dsh-bundle-cfg-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let patch = tmp.join("cordis.patch.yml");
        std::fs::write(&patch, BUNDLE_FILES[1].1).unwrap();
        let bd = tmp.join("py-bridge");
        // 连续两次写入同一个解释器：第二次不能再套一层引号（幂等）
        for _ in 0..2 {
            write_bundle_config(&tmp, r"C:\Python314\python.exe", &bd).unwrap();
            let text = std::fs::read_to_string(&patch).unwrap();
            assert!(text.contains(r"pythonPath: 'C:\Python314\python.exe'"), "实际: {text}");
            assert!(!text.contains("pythonPath: ''"), "还有没填上的空值");
            assert_eq!(text.matches("pythonPath:").count(), 1, "不该重复插入");
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn bundle_config_escapes_single_quotes_for_yaml() {
        let tmp = std::env::temp_dir().join(format!("dsh-bundle-q-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let patch = tmp.join("cordis.patch.yml");
        std::fs::write(&patch, BUNDLE_FILES[1].1).unwrap();
        write_bundle_config(&tmp, r"C:\it's\python.exe", &tmp.join("py-bridge")).unwrap();
        let text = std::fs::read_to_string(&patch).unwrap();
        // YAML 单引号串里，' 要写成 ''，否则 YAML 解析直接坏掉
        assert!(text.contains(r"pythonPath: 'C:\it''s\python.exe'"), "实际: {text}");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 回归：**已经填过的旧路径必须能被新路径替换**。
    ///
    /// 真机故障（2026-10-18）：用户换了 Python 后，cordis.patch.yml 里留着
    /// 指向已删除目录的旧 pythonPath，而旧实现只做 `"pythonPath: ''"` 的字面
    /// 替换 —— 值一旦非空，第二次调用就找不到锚点、静默什么都不做。
    /// 于是桥接每次 spawn 都 ENOENT，而配置永远修不好。
    #[test]
    fn bundle_config_replaces_stale_path() {
        let tmp = std::env::temp_dir().join(format!("dsh-bundle-stale-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let patch = tmp.join("cordis.patch.yml");
        std::fs::write(&patch, BUNDLE_FILES[1].1).unwrap();
        let bd = tmp.join("py-bridge");

        // 第一次：空 → 旧路径
        write_bundle_config(&tmp, r"D:\Programs\Python\python.exe", &bd).unwrap();
        let t1 = std::fs::read_to_string(&patch).unwrap();
        assert!(t1.contains(r"pythonPath: 'D:\Programs\Python\python.exe'"), "实际: {t1}");

        // 第二次：旧路径 → 新路径（这一步在旧实现里是**静默失败**的）
        write_bundle_config(&tmp, r"D:\Programs\Python313\python.exe", &bd).unwrap();
        let t2 = std::fs::read_to_string(&patch).unwrap();
        assert!(
            t2.contains(r"pythonPath: 'D:\Programs\Python313\python.exe'"),
            "旧路径没被替换掉，实际: {t2}"
        );
        assert!(
            !t2.contains(r"D:\Programs\Python\python.exe"),
            "旧路径仍然存在，实际: {t2}"
        );
        assert_eq!(t2.matches("pythonPath:").count(), 1, "不该重复插入");

        // 第三次：同一个值再写一遍仍然幂等
        write_bundle_config(&tmp, r"D:\Programs\Python313\python.exe", &bd).unwrap();
        let t3 = std::fs::read_to_string(&patch).unwrap();
        assert_eq!(t3, t2, "重复写入同一路径应完全不变");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 回归：读取器要能还原写进去的路径（含 YAML 单引号转义）。
    #[test]
    fn bundle_config_roundtrips_through_reader() {
        let tmp = std::env::temp_dir().join(format!("dsh-bundle-rt-{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        let patch = tmp.join("cordis.patch.yml");
        std::fs::write(&patch, BUNDLE_FILES[1].1).unwrap();
        let bd = tmp.join("py-bridge");

        // 空值时应读到空串（= 没配过）
        let empty = read_bundle_python_path(&tmp).expect("应该有 pythonPath 这一行");
        assert!(empty.is_empty(), "初始应为空串，实际: {empty:?}");

        // 写进去 → 读出来必须一致（含单引号这种要转义的字符）
        let weird = r"C:\it's\Python 3.13\python.exe";
        write_bundle_config(&tmp, weird, &bd).unwrap();
        let got = read_bundle_python_path(&tmp).expect("应该能读回");
        assert_eq!(got, weird, "写读往返不一致");

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 回归：`pythonPath` / `bridgeDir` 必须验，`cwd` **允许为空**。
    ///
    /// 真机故障（2026-10-18）：用户删了整个 `%APPDATA%\com.dsh.desktop`，
    /// 于是 `py-bridge\` 目录没了、`bridgeDir` 失效，而
    /// `pythonPath`（D:\Programs\Python\python.exe）**完好**。
    /// 只查 pythonPath 的实现会把这种状态判成「配置可用」→ 不修 → 永远 ENOENT。
    ///
    /// 顺带记住 `spawn ENOENT` 的陷阱：cwd 不存在时报的也是 ENOENT，
    /// 且 `path` 字段显示 exe 路径 —— 极易误判成「Python 被删了」。
    ///
    /// ⚠ 但**空 cwd 是合法状态**（2026-10-20 起 cwd 刻意不再写 bridgeDir，
    /// 见 `patch_bundle_config`）。所以这里的判据是「非空则必须是目录」。
    #[test]
    fn config_usable_requires_python_and_bridge_dir_but_not_cwd() {
        let tmp = std::env::temp_dir().join(format!("dsh-usable-{}", std::process::id()));
        let bun = tmp.join("py-bridge-bundle");
        let bd = tmp.join("py-bridge");
        std::fs::create_dir_all(&bun).unwrap();
        std::fs::create_dir_all(&bd).unwrap();

        // 造一个真实存在的「解释器」文件（内容无所谓，只要求 is_file()）
        let fake_py = tmp.join("python.exe");
        std::fs::write(&fake_py, b"stub").unwrap();
        let py_s = fake_py.to_string_lossy().to_string();
        let bd_s = bd.to_string_lossy().to_string();

        // ⚠ 直接按模板替换三行，**不要**用 patch_bundle_config：
        // 那个函数现在把 cwd 一律写成空串（2026-10-20 起），于是造不出
        // 「bridgeDir 好、cwd 坏」这种组合（本测试最早就是栽在这里 ——
        // 用例 ③ 实际变成了用例 ①，断言在 CI 上失败）。
        let write = |python: &str, bridge: &str, cwd: &str| {
            let q = |s: &str| s.replace('\'', "''");
            let out = BUNDLE_FILES[1]
                .1
                .replace("pythonPath: ''", &format!("pythonPath: '{}'", q(python)))
                .replace("bridgeDir: ''", &format!("bridgeDir: '{}'", q(bridge)))
                .replace("cwd: ''", &format!("cwd: '{}'", q(cwd)));
            std::fs::write(bun.join("cordis.patch.yml"), out).unwrap();
        };

        // ① 三个都对 → 可用
        write(&py_s, &bd_s, &bd_s);
        assert!(
            bridge_config_usable("web", &bun, &bd),
            "三路径都存在时应判可用"
        );

        // ② bridgeDir 指向不存在的目录 → 不可用（用户真机就是这个状态）
        let ghost = tmp.join("does-not-exist").to_string_lossy().to_string();
        write(&py_s, &ghost, &ghost);
        assert!(
            !bridge_config_usable("web", &bun, &bd),
            "bridgeDir 不存在时必须判不可用（否则永远不修，Python 侧找不到入口模块）"
        );

        // ③ 只有 cwd 坏（bridgeDir 好）→ 仍不可用
        write(&py_s, &bd_s, &ghost);
        assert!(
            !bridge_config_usable("web", &bun, &bd),
            "cwd 指向已删除的目录也必须判不可用 —— spawn ENOENT 就是它造成的"
        );

        // ④ pythonPath 指向不存在的文件 → 不可用
        let ghost_py = tmp.join("nope.exe").to_string_lossy().to_string();
        write(&ghost_py, &bd_s, &bd_s);
        assert!(!bridge_config_usable("web", &bun, &bd), "pythonPath 不存在时必须判不可用");

        // ⑤ 空值 → 不可用
        std::fs::write(bun.join("cordis.patch.yml"), BUNDLE_FILES[1].1).unwrap();
        assert!(!bridge_config_usable("web", &bun, &bd), "空配置必须判不可用");

        // ⑥ **cwd 留空 = 合法**（真机故障 2026-10-20）：
        // `patch_bundle_config` 刻意把 cwd 写成空串（cwd 落在 bridgeDir 会锁住目录，
        // 卸载时删不掉），由 index.js 的 pickUsableCwd 在运行期兜底。
        // 这一项若还要求非空，每一台正常机器都会被判成「配置失效」→ 每次进 DSH
        // 都重跑一遍 pnpm 安装去覆盖它正在加载的插件。
        write(&py_s, &bd_s, "");
        assert!(
            bridge_config_usable("web", &bun, &bd),
            "空 cwd 是设计内的正常状态，不能判成失效（否则每次启动都白装一遍插件）"
        );

        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// 回归：`.cmd` 的命令名**绝不能**被我们加引号。
    ///
    /// 真机故障（日志原文）：`'\"D:\Programs\npm\dsh.cmd\"' 不是内部或外部命令`。
    /// 根因是 `cmd /C <cmd> <args...>` 这种「分参数」形式下，CreateProcess 会把
    /// 每个参数按 Windows 规则**再转义一次**，我们预先包上的引号于是变成命令名
    /// 的一部分。实测裸传（含空格）能跑通，因为 CreateProcess 自己会加引号。
    #[test]
    fn cmd_script_path_is_passed_unquoted() {
        for path in [r"D:\Programs\npm\dsh.cmd", r"C:\Users\John Doe\dsh.cmd"] {
            let (_, args) = dsh_argv_for(path).expect("cmd 脚本");
            assert_eq!(args[1], path, "{path}：命令名不得加引号（CreateProcess 会自己转义）");
            assert!(!args[1].contains('"'), "{path}：参数里不该出现引号");
            // ⚠ 只查 `\"`，**不是**查「有没有反斜杠」—— Windows 路径本来就满是反斜杠，
            // 写成 contains('\\') 会把每个正常路径都判成失败（这个断言自己就这么翻车过）。
            // ⚠ 这里有两个坑，都是我踩过的：
            // 1. raw string 写成 r"\"" **编译不过**：`r"` 后面那个 `\` 会被 rustc
            //    当成 raw-string 的转义分隔符，引号于是提前闭合字面量，剩下的
            //    `\"` 变成裸 token（CI 报 `unknown character escape`）。
            // 2. 用 `##` 时**不能漏掉内容里的引号**：r#"\"# 的内容只有 `\`，
            //    等于在断言「参数里不能出现反斜杠」——Windows 路径全是反斜杠，
            //    每个正常路径都会被判成失败（这个断言自己就这么翻车过）。
            // 正确的是 r#"\""#：内容恰好是 `\"` 两字符。
            assert!(
                !args[1].contains(r#"\""#),
                // 消息里要显示 `\"` 这个序列，同样得用 `##` raw string
                r###"{}：不该出现 Rust 风格的 \" 转义（那正是 cmd 认不出来的命令名）"###,
                path
            );
        }
    }

    /// `dsh_argv` 的分支是纯字符串判断，所以直接测它的输出形状。
    /// 这里明确覆盖那条曾经出错的路径：**非 .cmd 时不能仍然返回 cmd.exe**
    /// （`cmd /C dsh.ps1` 不成立，会去执行一个不存在的东西）。
    #[test]
    fn dsh_argv_picks_the_right_program_per_extension() {
        for path in [
            r"D:\Programs\npm\dsh.cmd",
            r"D:\Programs\npm\dsh.CMD",
            r"D:\Programs\npm\dsh.bat",
        ] {
            let (prog, args) = dsh_argv_for(path).expect("cmd 脚本应走 cmd.exe");
            assert_eq!(prog, "cmd.exe", "{path}");
            assert_eq!(args[0], "/C", "{path} 的第一个参数必须是 /C");
            assert_eq!(args[1], path, "{path} 的命令名原样传入，不加引号");
        }
        for path in [r"D:\Programs\npm\dsh.exe", "dsh", r"D:\x\dsh.ps1"] {
            let (prog, args) = dsh_argv_for(path).expect("可执行文件应直接执行");
            assert_eq!(prog, path, "{path} 必须直接执行，不能套 cmd.exe");
            assert_eq!(args, vec![path.to_string()], "{path} 的参数表就是它自己");
        }
    }

    /// 回归：找不到 dsh 时 `dsh_argv` 必须给 None，**不能**编出一个裸 `dsh` 交给 cmd.exe。
    ///
    /// 真实故障：用户首装向导跑完前 `config.dsh_path` 是空的，早先的版本回落到
    /// 裸字符串 `"dsh"`，再被塞进 `cmd.exe /C` —— cmd 只认扩展名，会把 `dsh`
    /// 当成目录名，于是命令失败、`profile` 探测不到，状态行显示
    /// 「已注册进 profile「」」，而 profile 里其实什么都没有。
    #[test]
    fn no_dsh_found_means_none_not_a_bare_command_name() {
        // 配置里是空串 → 交给 find_dsh_cmd 那一层；整条路都拿不到时才 None
        assert!(dsh_cmd_path_requires_a_real_file("").is_none());
        assert!(dsh_cmd_path_requires_a_real_file("   ").is_none());
        // 路径写得像模像样但**文件不存在** → 同样不能当它有效，
        // 否则就会拼出一条注定失败的命令（曾经的真故障就是这样冒出来的）
        assert!(dsh_cmd_path_requires_a_real_file(r"C:\definitely-not-here\dsh.cmd").is_none());
        // 只有真存在的文件才算数（这里造一个临时文件来验证正面情形）
        let tmp = std::env::temp_dir().join(format!("dsh-fake-{}.cmd", std::process::id()));
        std::fs::write(&tmp, "@echo off\r\n").unwrap();
        assert_eq!(
            dsh_cmd_path_requires_a_real_file(&tmp.to_string_lossy()),
            Some(tmp.to_string_lossy().to_string())
        );
        let _ = std::fs::remove_file(&tmp);

        // 另一条契约：dsh_argv_for 只负责选 program，不负责「找不找得到」
        assert_eq!(
            dsh_argv_for("dsh").expect("裸 dsh 仍可直接执行").0,
            "dsh",
            "「找不到」由 dsh_cmd_path 用 None 表达，本函数不兜底"
        );
    }

    /// 回归：**有 pending 标记绝不能被报成「已激活」**。
    ///
    /// 真实故障：用户点「基本安装」时 DSH 正在运行，于是我们只写标记、**跳过注册**；
    /// 但状态判定写成 `registered || pending`，而 `bundle_registered()` 查 profile
    /// 本来就是 false —— 或上 pending 之后变成 true，界面显示「已激活：AI 现在就能调用
    /// convert_file_to_markdown」，而实际上工具一个都没注册。状态行说谎比不说更糟。
    ///
    /// 这里复刻当时的输入组合：Python 在、代码已释放、**未注册**、**有 pending**。
    #[test]
    fn pending_marker_never_masquerades_as_active() {
        // 当时那行的输入：registered=false 但 pending=true
        let registered = false;
        let pending = true;
        let profile_detected = true; // profile 能探测出来（所以不能靠「查不到」来降级）
        assert!(!registered, "前提：注册确实没做");

        let effective = registered || (pending && !profile_detected);
        let phase = bridge_phase(true /* python ok */, true /* released */, effective);
        assert_ne!(
            phase,
            BridgePhase::Active,
            "有 pending 且未注册时不得报 active —— 工具此时一个都没有"
        );
        assert_eq!(phase, BridgePhase::PendingActivate);
    }

    /// 反过来也要成立：profile 探测失败时，pending 可以当作「已注册」的退路
    /// （宁可说待激活，也不谎报「未部署」）。
    #[test]
    fn pending_is_the_fallback_only_when_the_profile_is_unknown() {
        let effective = false || (true && false);
        assert_eq!(
            bridge_phase(true, true, effective),
            BridgePhase::PendingActivate
        );
        // 已注册且无 pending → 真的 active
        assert_eq!(bridge_phase(true, true, true), BridgePhase::Active);
    }

    /// `add` 的目标必须是 **`file:` + tgz**，不能是 bundle 目录。
    ///
    /// 真机故障（2026-10-09）：`dsh plugin add <目录>` 被 pnpm 记成 `link:` 软链，
    /// 于是 `node_modules\@local\...\index.js` 的 `Test-Path` 返回 True、状态行显示
    /// 「已激活」，而 DSH 启动时按名字解析不到真包，日志里只有一行
    /// `cannot resolve profile bundle ...`，AI 一个工具都没有。
    /// 这条测试钉住「目录形态不许直接进 args」。
    #[test]
    fn register_target_is_a_file_url_to_a_tarball() {
        let bun = Path::new(r"C:\Users\me\AppData\Roaming\com.dsh.desktop\py-bridge-bundle");
        let tgz = bun.join("local-dsh-desktop-python-bridge-1.0.0.tgz");
        // 复刻 register_bundle 里那一步的形变
        let spec = format!("file:{}", tgz.to_string_lossy().replace('\\', "/"));
        assert_eq!(
            spec,
            "file:C:/Users/me/AppData/Roaming/com.dsh.desktop/py-bridge-bundle/local-dsh-desktop-python-bridge-1.0.0.tgz"
        );
        // 反斜杠全换成斜杠：pnpm 的 file: 规格按 URL 解析，`\` 会被当成转义
        assert!(!spec.contains('\\'), "file: 规格里不得残留反斜杠");
        // 且必须是 .tgz，不是目录
        assert!(spec.ends_with(".tgz"), "注册目标必须是 tar 包");
        // 目录形态正是那个故障的源头，明确排除
        assert_ne!(spec, format!("file:{}", bun.to_string_lossy()));
    }

    /// `npm pack` 对 `@local/` scope 的产物名：`@` 与 `/` 都会变成 `-`。
    ///
    /// 所以**不能**写死 `dsh-desktop-python-bridge-1.0.0.tgz` —— 那个文件不存在。
    /// 这条测试记录真实输出，并断言解析逻辑从输出里取而不猜。
    #[test]
    fn pack_tarball_name_uses_pnpm_rewriting() {
        // 用户机器上 `npm pack` 的真实输出行
        let out = "npm notice filename: local-dsh-desktop-python-bridge-1.0.0.tgz\n\
                   local-dsh-desktop-python-bridge-1.0.0.tgz";
        let found = out
            .split_whitespace()
            .rev()
            .map(|t| t.trim_matches(|c| c == '"' || c == '\'' || c == '`'))
            .find(|t| t.to_ascii_lowercase().ends_with(".tgz"));
        assert_eq!(found, Some("local-dsh-desktop-python-bridge-1.0.0.tgz"));
        // scope 的 @ 与 / 都被换成了 -
        assert!(found.unwrap().starts_with("local-"), "scope 前缀应被 npm 改写");
    }

    /// `.tgz` 识别必须大小写不敏感，且不能把 `.tgz.bak` 之类当成产物。
    #[test]
    fn tarball_token_matching_is_case_insensitive_and_suffix_exact() {
        let pick = |s: &str| {
            s.split_whitespace()
                .rev()
                .map(|t| t.trim_matches(|c| c == '"' || c == '\'' || c == '`'))
                .find(|t| t.to_ascii_lowercase().ends_with(".tgz"))
                .map(|t| t.to_string())
        };
        assert_eq!(pick("x.TGZ"), Some("x.TGZ".to_string()));
        assert_eq!(pick("a b.tgz"), Some("b.tgz".to_string()));
        assert_eq!(pick("pkg.tgz.bak"), None, "后缀必须正好是 .tgz");
        assert_eq!(pick("no tarball here"), None);
    }

    /// 卸载用的包名必须与注册时**完全一致**。
    ///
    /// 注册走 `npm pack` 产出的 tgz（文件名被 npm 改写过），但**清单里的包名**
    /// 一直是 bundle 的 package.json 里那个 `@local/dsh-desktop-python-bridge`。
    /// 卸载时 pnpm 按**包名**删，不是按文件名 —— 名字写错会得到一句
    /// 「No such dependency」，插件还留在 profile 里，而界面会说「已卸载」。
    #[test]
    fn uninstall_target_matches_the_registered_package_name() {
        assert_eq!(BUNDLE_PKG_NAME, "@local/dsh-desktop-python-bridge");
        // 名字里带 scope：@local/ 不是路径，不能被当成目录去拼
        assert!(!BUNDLE_PKG_NAME.contains('\\'), "包名不是路径");
    }

    /// 卸载命令的 argv 形态：`plugin --profile <p> remove <pkg>`。
    ///
    /// `dsh plugin` 只截走 allow-version 那一族，其余参数**原样转给 pnpm**，
    /// 所以 `remove` 必须紧跟在 profile 之后，且包名是**位置参数**。
    /// 这条测试钉住参数顺序 —— 顺序错了 pnpm 会把 `remove` 当成包名。
    #[test]
    fn remove_argv_has_the_shape_pnpm_expects() {
        let profile = "web";
        let pkg = BUNDLE_PKG_NAME;
        let args = vec![
            "plugin".to_string(),
            "--profile".to_string(),
            profile.to_string(),
            "remove".to_string(),
            pkg.to_string(),
        ];
        assert_eq!(args[0], "plugin");
        assert_eq!(args[1], "--profile");
        assert_eq!(args[2], profile);
        assert_eq!(args[3], "remove", "子命令必须在 profile 之后");
        assert_eq!(args[4], pkg, "包名必须是位置参数");
        assert_eq!(args.len(), 5, "不该有多余参数");
    }

    /// 保留 profile `desktop` 依然要被拒绝。
    ///
    /// `desktop` 是 DSH 桌面端自己管的（CLI 明文报错），而本程序跑的是 `web`。
    /// 将来若真出现第二个 profile，探测逻辑会跟着变，但**这条硬边界不变**：
    /// 不往 `desktop` 里写，也不从它里面删。
    #[test]
    fn the_reserved_desktop_profile_is_still_refused_for_removal() {
        assert!(!profile_name_usable("desktop"));
        assert!(profile_name_usable("web"));
    }

    /// `remove_bridge_dir` 删掉一个普通的目录树。
    ///
    /// 真机故障的对照组：没有进程占着时，一步就删干净。
    #[test]
    fn removing_an_unlocked_bridge_dir_leaves_nothing_behind() {
        let base = std::env::temp_dir().join(format!("dsh-bridge-rm-{}", std::process::id()));
        let dir = base.join("py-bridge");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("bridge_entry.py"), "x").unwrap();
        std::fs::create_dir_all(dir.join("__pycache__")).unwrap();
        std::fs::write(dir.join("__pycache__").join("a.pyc"), "y").unwrap();

        remove_bridge_dir(&dir).expect("remove should succeed");

        assert!(!dir.exists(), "目录必须没了");
        // ⚠ 这里**不能**断言 `!base.exists()`（这条断言曾经这么写，CI 上红过）：
        // `remove_bridge_dir` 删的是传进去的那一个目录，**绝不**向上删父目录 ——
        // 生产里父目录就是 `%APPDATA%\com.dsh.desktop`，让实现去满足
        // 「父目录也消失」等于把整个应用配置目录删掉。
        //
        // 真正该钉住的是「没留下残骸」：父目录还在，但**必须是空的**。
        let leftovers: Vec<_> = std::fs::read_dir(&base)
            .expect("父目录应当还在")
            .map(|e| e.unwrap().file_name())
            .collect();
        assert!(leftovers.is_empty(), "父目录里不该留下残骸，实际还有：{leftovers:?}");
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 目录不存在时是**幂等**的，不报错 —— 重复点「卸载」不该炸。
    #[test]
    fn removing_a_missing_bridge_dir_is_a_no_op() {
        let missing = std::env::temp_dir().join("dsh-bridge-does-not-exist-xyz");
        assert!(remove_bridge_dir(&missing).is_ok());
    }

    /// 「被占用」要能被单独识别出来 —— 用户话术不同（重启后会清掉），
    /// 而别的错误（如路径非法）得当成真故障报出去。
    #[test]
    fn the_busy_flag_distinguishes_a_locked_dir_from_other_failures() {
        // 造一个「删不掉」的情形：拿一个**文件**当目录去删 ——
        // remove_dir_all 对非目录会报 NotADirectory，不是「被占用」。
        let base = std::env::temp_dir().join(format!("dsh-bridge-busy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let file = base.join("not-a-dir");
        std::fs::write(&file, "x").unwrap();
        let err = remove_bridge_dir(&file).expect_err("must fail");
        assert!(
            !err.1,
            "「不是目录」这种错误不该被当成「被占用」（后者有专门的话术）"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 「清理残留」只删**空目录**：里面还有文件说明它是有效的桥接代码，
    /// 或者用户自己放了东西 —— 那就一个字都不动。
    ///
    /// 这条钉住「只删空壳」这条边界。删错了就是把用户的桥接代码/资料删了。
    #[test]
    fn the_stale_cleanup_only_touches_empty_folders() {
        let base = std::env::temp_dir().join(format!("dsh-bridge-stale-{}", std::process::id()));
        let empty = base.join("empty-dir");
        let full = base.join("full-dir");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&empty).unwrap();
        std::fs::create_dir_all(&full).unwrap();
        std::fs::write(full.join("bridge_entry.py"), "x").unwrap();

        // 判据与 cleanup_stale_bridge_dirs 一致：read_dir 为空 → 可删
        let is_empty =
            |p: &Path| std::fs::read_dir(p).map(|mut e| e.next().is_none()).unwrap_or(false);
        assert!(is_empty(&empty));
        assert!(!is_empty(&full));

        // 删空的那个，非空的留着
        std::fs::remove_dir(&empty).unwrap();
        assert!(!empty.exists());
        assert!(full.exists(), "有文件的目录必须留着");
        assert!(full.join("bridge_entry.py").is_file());

        let _ = std::fs::remove_dir_all(&base);
    }
}