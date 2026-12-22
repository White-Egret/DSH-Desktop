use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

use crate::{detect, i18n, secret};

/// Launcher 的持久化配置，保存于 %APPDATA%\com.dsh.desktop\config.json
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    /// npm.cmd 完整路径（用于更新 DSH / 查询最新版本）；留空或失效时自动检测
    pub npm_path: String,
    /// npm 的**缓存目录**（首选项「npm 缓存位置」）。留空 = 不动 npm 自己的配置
    /// （用 npm 默认位置，Windows 上即 `%LOCALAPPDATA%\npm-cache`）。
    /// 非空时这个值会落到两个地方，且两处指向同一个目录：
    ///   ① npm 的用户级配置文件 `~/.npmrc` 的 `cache=` 一行（这样**终端里的 npm** 也跟着用，
    ///      见 `apply_npm_cache` 的「最小行编辑」）；
    ///   ② 本程序代跑的 npm 命令行的 `--cache <目录>`（装/更新 DSH、包列表、版本查询），
    ///      这样日志里那行命令复制出来就能复现同样的行为。
    pub npm_cache_dir: String,
    /// dsh.cmd 完整路径（用于启动 DSH）；留空或失效时自动检测
    pub dsh_path: String,
    /// DSH 家目录：DSH 摆放配置文件的地方（通过 DSH_HOME 环境变量传给 DSH）
    /// 启动进程的工作目录自动取其上一级目录；DSH 的工作区在网页内随意指定
    ///
    /// 与它配套的用户环境变量**没有开关**（早期版本有一个「写入 DSH_HOME」勾选框，
    /// 用户拍板改成自动）：只要这个家目录不是默认值，保存后就由 `apply_dsh_home_env`
    /// 自动写进 `HKCU\Environment\DSH_HOME`（REG_SZ），这样**用户另外打开的终端**里的
    /// `dsh` 也用同一个家目录；改回默认值则按归属规则删值（决策内核 detect::plan_home_env）。
    /// 关键边界不变：它**不影响本程序自己** —— 日常启动（process.rs）与安全模式（safe.rs）
    /// 都用 `cmd.env("DSH_HOME", …)` 显式覆盖继承值，安全家目录还另由 USERPROFILE 推导。
    pub dsh_home_dir: String,
    /// 「把 pnpm 的源对齐到 npm」**之前** pnpm 的源（恢复按钮要靠它原路退回）。
    /// 空串 = 没有记录（从未对齐过、或已恢复）。
    ///
    /// 只经 `write_config_key` 单键写入（对齐时写、恢复成功后清空），因为它对应的是
    /// 一个动作而不是偏好；但 `save_config` 是整份结构体落盘，所以前端也把这个字段
    /// 原样带回（同 `node_min_ack` 的处理），否则一次「保存首选项」就会把它抹成空串、
    /// 恢复按钮随之消失。
    pub pnpm_registry_prev: String,
    /// DSH Web 服务端口（默认 3080，可在设置页修改，1~65535）
    pub port: u16,
    /// 附加启动参数（空格分隔，追加在 `dsh <profile> --port <port> --no-open` 之后）
    pub extra_args: String,
    /// 当前激活的 DSH Profile：`<DSH_HOME>/profiles/<name>` 里的 name，
    /// 也就是启动命令的**第一段**（`dsh <name>` 等价于 `dsh --profile <name>`，
    /// 见 `profiles::validate_boot_name` 与 `process::launch_args_for`）。
    ///
    /// 空串 = 老配置没有这个键。注意结构体上的 `#[serde(default)]` 是**字段级**的：
    /// 缺键时 serde 取的是 `String::default()`（空串），**不是** `Config::default()`
    /// 里的 `"web"`。所以真正兜底的是 `config::active_profile()`，`Default` 里的值
    /// 只服务全新环境。
    pub profile: String,
    /// 能力 pending 的目标 profile：安装那一刻记下「这些 pending 是给谁的」。
    /// 三个能力（python_bridge_pending / office_bridge_pending / mst_pending）共用一份
    /// （同一次安装动作、同一个当前 profile）。
    ///
    /// 为什么需要：pending 是全局标记，没有「这是给哪个 profile 装的」。在 web 里装能力
    /// （DSH 在跑 → 只写 pending）→ 还没重启就切到 devdemo → DSH 以 devdemo 重启 →
    /// activate_pending 把 pending 消费在 devdemo 上，web 永远没装上。
    /// 空串 = 老配置没有这个键，按旧行为处理（谁启动谁消费），只会在升级后的第一次出现。
    pub bridges_pending_profile: String,
    /// DSH 的 npm 包名（用于 `npm view <name> dist-tags` 与更新命令）
    pub package_name: String,
    /// 等待 DSH 就绪的超时时间（秒）；0 = 一直等待（只要 DSH 进程还活着）
    pub health_timeout_secs: u64,
    /// 点击主窗口 X 时的行为："tray" = 隐藏到托盘（默认），"quit" = 退出程序
    pub close_action: String,
    /// 界面语言："zh" = 中文（默认），"en" = English。
    /// 保存时同步写入 DSH 偏好层（profile 的 cordis.patch.yml；旧版 settings.yaml
    /// 一并写出）的 locale.preference，让 DSH 自身的 Web 界面跟随中英文切换。
    pub language: String,
    /// 外观："light" = 浅色，"dark" = 深色，"system" = 跟随系统（默认）。
    /// 同时控制桌面端界面（前端 data-theme + 原生标题栏 set_theme）与 DSH Web 界面：
    /// 保存时写入 ui-theme.preference（cordis.patch.yml；旧版 settings.yaml 一并写出）。
    /// 旧版 DSH 的 settings-file 提供器监视文件、已打开的页面实时换肤；
    /// 新版 DSH（0.2.x）在启动时解析补丁层，主题在其下次启动后生效。
    /// 老配置（无此字段）首次加载时继承 DSH 现有主题（cordis.patch.yml，回落旧版
    /// settings.yaml），避免升级即覆盖。
    pub appearance: String,
    /// 最近一次交给内嵌 WebView 的 DSH 页面完整地址，**以 DPAPI 密文（十六进制）存放**
    /// （地址可能带 `?token=<base64url>` 会话令牌，明文绝不落盘 —— 安全审查 MEDIUM-2，
    /// 加解密原语见 secret.rs）。这是程序自己写的运行时记忆（不是用户设置），只用于
    /// 「连接现有服务 / 页面重开」这类没有新进程输出的场景；读取侧（process.rs）
    /// 每次使用前重新校验形状与端口。
    /// 字段名带 `_enc` 是刻意的：读代码/读配置文件的人一眼就知道它不是一个能直接用的地址。
    pub last_url_enc: String,
    /// 用户「保留过低版本 Node 并继续」的决定记录：内容是当时确认过的**最低版本**
    /// （如 `24.22.3`）。为空 = 没确认过；与当前 NODE_MIN_VERSION 不同 = 程序把下限
    /// 提高了，需要重新问一次。取值由 remember_node_min_ack 做读取-修改-写回，
    /// 不经过设置页，避免把「一次性确认」变成用户要维护的配置项。
    pub node_min_ack: String,
    /// 安全模式：进入前是否重置环境基线（默认 false = 不重置，沿用已有安全环境）。
    /// 开启时若 `%USERPROFILE%\.dsh-safe` 已存在，整目录重命名为
    /// `.dsh-safe-archive-<YYYYMMDD-HHMMSS>` 归档后重建空目录，
    /// 保证每次进入安全模式都是「除借用的凭据外全空」的原厂状态；
    /// 关闭（默认）时沿用已有 .dsh-safe —— 上一轮安全模式的配置与日志得以保留，
    /// 但凭据文件仍会每次覆盖拷贝为当前有效版本。
    /// 首次进入（目录还不存在）时两条路径结果相同：都是只含凭据的空家目录。
    pub safe_reset_baseline: bool,
    /// 安全模式：修复验证等待秒数（默认 80）。退出安全模式并按日常路径重启后，
    /// 日常实例在该时间内未就绪则提示「修复可能未成功」并提供返回安全模式入口。
    /// 0 = 不做验证提示。保存时非 0 值会被收敛到 5~3600 秒（与就绪超时同一刻度）。
    pub safe_verify_secs: u64,
    /// 工具栏模式："pinned" = 固定显示（默认，等同历史行为）；"auto" = 自动隐藏
    /// （鼠标移到窗口顶部约 8px 的触发条时滑出，移开工具栏半秒后收起）。
    /// 这里只存**用户偏好**：实际生效判定在 process.rs（`content_offset_for`），
    /// 且只在日常模式生效 —— 安全模式强制固定显示，因为安全模式的退出按钮与
    /// 琥珀色徽标就长在工具栏上，把它藏起来等于把用户困在安全模式里。
    pub toolbar_mode: String,
    /// 我们把「DSH 的安装位置」写进 npm 用户配置（`~/.npmrc` 的 `prefix=`）**之前**，
    /// npm 原来解析出的全局目录；空串 = 写的时候配置里本来就没有这一行。
    ///
    /// 为什么必须记下来：那一行是我们替用户写的，卸载时就该原路退回 —— 直接删掉会把
    /// 「用户本来自己配过 prefix」的机器悄悄改回 npm 默认目录，那台机器上**其它**全局包
    /// 会因此集体「找不到」。
    ///
    /// 与 `pnpm_registry_prev` 同一套处理：只走 write_config_key 单键读改写，
    /// 前端 save_config 时原样带回。
    pub npm_prefix_prev: String,
    /// 「`~/.npmrc` 里现在那一行 `prefix=` 是不是本程序写的」（`npm_prefix_prev` 为空时
    /// 必须有它，才能区分两种现实：本来就没有这一行 vs 我们没记下原值）。
    ///
    /// 两者的卸载动作不同 —— 前者该删掉那行，后者**绝不能动**（见 process.rs::uninstall_dsh）。
    /// 旧版本装好的机器两个字段都是默认值（false + 空串），于是卸载时走「不动那一行」
    /// 这条保守路径，正是我们要的：那时用户机器上的 prefix 可能是他自己 `npm config set` 的。
    pub npm_prefix_claimed: bool,
    /// 启动等待页（诗句那页）是否播放背景音乐。
    ///
    /// 默认 true：这一页平均要停留几十秒，安静得有点长；音量单独走
    /// `startup_music_volume`（默认 60，中等偏明显的存在感），不想要的用户在首选项一键关掉即可。
    ///
    /// 与界面语言无关：内置曲是程序合成的（不依赖任何资源文件与网络），
    /// 自选曲由用户自己指定，两条路径都由 main.js 统一控制起停。
    pub startup_music_enabled: bool,
    /// 用户自选的音乐文件完整路径；空串 = 用内置曲（程序用 Web Audio 合成的
    /// 一段五声音阶琶音，见 main.js 的 music 模块）。
    ///
    /// 为什么**不**走 Tauri 的 assetProtocol 直接让前端播 `file://`：
    /// 那个开关本程序是刻意关着的（见 tauri.conf.json），打开它等于把
    /// 「内嵌的 DSH 页面（不可信的 http://127.0.0.1 来源）也能读本机任意文件」
    /// 这件事放回来。所以这里只存路径，由 `process::read_startup_music`
    /// **读那一个已保存的文件**再回传给前端（见该命令的注释）。
    pub startup_music_path: String,
    /// 背景音乐音量，0~100。内置曲与自选曲共用同一档。
    /// 默认 60：内置曲实测峰值约 -12 dBFS，能明确听出氛围又不至于吵；
    /// 觉得响的用户拖低即可，曲子本身不削波。
    pub startup_music_volume: u32,
    /// Python 能力桥接的「待激活」标记：内容是安装时生成的 pending 记录
    /// （解释器路径，见 py_bridge::pending_record）。空串 = 没有 pending。
    ///
    /// ⚠ 它**必须**是 Config 的字段，不能只靠 write_config_key 单键写入。
    /// 真机教训（2026-10-11，测试机实测）：这个键最初只走单键写，结构体里没有
    /// 对应字段，于是任何一次「load → 整体写回」—— 前端保存首选项、set_last_url
    /// 等一切单键写 —— 都会在反序列化时把它当未知键丢弃。后果：安装时 DSH 正在
    /// 跑 → 只留标记等重启；重启前一次 save_config 把标记抹掉；随后两次重启
    /// activate_pending 都静默返回（当时它还没有自愈与日志），注册从未发生，
    /// desktop.log 与 dsh.log 双双空白，AI 看不到任何 Python 工具。
    /// 三层防线：①本字段让 load/save 往返不再丢它；②save_config 的
    /// 「缺字段沿用磁盘值」兜底（与 node_min_ack 同款）；③activate_pending
    /// 的自愈进门 —— 标记丢了，只要桥接代码已释放就照样补注册。
    pub python_bridge_pending: String,
    /// OnlyOffice Document Server 的端口（默认 8080）。
    /// 安装时原样写进安装器参数 `/DS_PORT=<port>`，之后探测与健康检查都用它。
    /// 目前不在设置页暴露（预检会实际试绑，占用时报错而不是静默换端口——
    /// 换端口会让 §3.3 的 local.json 合并与插件配置对不上）。
    pub office_docserver_port: u16,
    /// office-bridge 插件文档服务的端口（默认 3310）。
    /// 这里记的是**期望值**：插件被占时会自动顺延（最多 10 个），实际端口以
    /// 插件自己的 `GET /status` 为准（`docPort` vs `docPortConfigured`）。
    pub office_doc_port: u16,
    /// Document Server 对外 URL；空串 = `http://127.0.0.1:<office_docserver_port>`。
    /// 目前没有任何路径会把它写成非空（本机固定 127.0.0.1），字段留着是为了
    /// 将来「Document Server 装在别的机器/端口」时不改结构体。
    pub office_docserver_url: String,
    /// Document Server 的实际安装目录（探测的兜底来源 + 卸载时定位 `unins000*.exe`）。
    /// 安装成功后由 office.rs 写入；运行时记忆字段，不是设置页字段。
    pub office_install_dir: String,
    /// office-bridge 的「待激活」标记（内容 = 安装时的 docserver 端口快照，仅作日志线索）。
    /// 空串 = 没有 pending。
    ///
    /// ⚠ 与 python_bridge_pending 同一条真机教训：**必须**是 Config 正式字段 +
    /// save_config 的「缺字段沿用磁盘值」兜底 + activate_pending 自愈三选一，
    /// 否则任何一次「load → 整体写回」都会把它当未知键抹掉（详见那个字段的注释）。
    pub office_bridge_pending: String,
    /// 「记忆，技能与工具」（dsh-tool-search + dsh-memory2skill）的待注册标记。
    /// 值是**还差注册的包名**逗号列表：`"dsh-tool-search,dsh-memory2skill"` / `"dsh-memory2skill"` /
    /// `""`（空 = 没有 pending）。用列表而不是一个布尔，是为了支持**部分失败**：
    /// 只装成一个时，pending 里只剩没装上的那一个，下次进入 DSH 只重试它。
    ///
    /// ⚠ 同样必须走三条防线（照上面两个 pending 字段的真机教训，缺一不可）：
    /// ①本字段（load/save 往返不丢）；②save_config 的「缺字段沿用磁盘值」兜底；
    /// ③`mst::activate_pending` 的自愈进门（标记丢了，只要 tgz 已释放就照样补注册）。
    ///
    /// 旧名 `kb_pending` 的兼容：这个块以前叫 kb（知识库），改名 mst 后老配置里
    /// 那个键不能丢 —— serde alias 让旧键仍能读进来；下次写盘时自然只剩新键。
    #[serde(alias = "kb_pending")]
    pub mst_pending: String,
    /// 「最近一次 mst 注册成功」的时刻（UNIX 毫秒的**十进制字符串**）。
    /// 空串 = 老配置没记过 / 从未注册。
    ///
    /// 旧名 `kb_registered_at` 同上，用 serde alias 兼容老配置。
    ///
    /// 用途只有一个：状态文案区分「刚注册、要重启 DSH 才加载」与「DSH 已在
    /// 注册之后启动过、工具真的可调用」—— 判据是 `dsh_started_at >= 本值`。
    /// 与 mst_pending 同一套单键读-改-写（write_config_key），不是 UI 设置项。
    ///
    /// ⚠ 刻意用 String 而不是 u64：`write_config_key` 把值写成 JSON 字符串
    /// （line 1919 的 Value::String），数值字段会整份 config 反序列化失败。
    #[serde(alias = "kb_registered_at")]
    pub mst_registered_at: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            // 不硬编码任何个人路径；加载时按本机环境自动检测填充
            npm_path: String::new(),
            // 空 = 不改动 npm 的缓存配置（回到 npm 自己的默认位置）
            npm_cache_dir: String::new(),
            dsh_path: String::new(),
            dsh_home_dir: default_dsh_home_dir(),
            // 旧配置里的 `export_home_env` 键没有对应字段了：写不写 DSH_HOME 现在按
            // 「家目录是否默认」自动决定（见 is_default_home_dir），serde 不认未知字段，
            // 老 config.json 里那个键会被安静地忽略。
            // 还没有「对齐前的 pnpm 源」可记
            pnpm_registry_prev: String::new(),
            port: 3080,
            extra_args: String::new(),
            // 默认跑 DSH 的默认 web profile（`dsh web`）。老配置缺这个键时由
            // `active_profile()` 兜底，见该函数。
            profile: "web".to_string(),
            package_name: "@deepseek-ai/dsh".to_string(),
            // DSH 冷启动（尤其重启电脑后首次）可能需要 1~2 分钟以上，默认给足 6 分钟
            health_timeout_secs: 360,
            // 默认点 X 隐藏到托盘（后台继续运行）；可在设置页改为退出程序
            close_action: "tray".to_string(),
            // 默认中文界面
            language: "zh".to_string(),
            // 默认跟随系统外观（DSH 的 ui-theme 默认值也是 system，两边一致）
            appearance: "system".to_string(),
            last_url_enc: String::new(),
            // 空 = 还没在「Node 版本过低」告警里选过「保留该版本继续」
            node_min_ack: String::new(),
            // 安全模式默认**不**重置基线：沿用已有 .dsh-safe，上一轮安全模式的
            // 配置与日志得以保留；想每次进入都回到原厂基线可在首选项里开启
            safe_reset_baseline: false,
            // 修复验证默认等 80 秒
            safe_verify_secs: 80,
            // 工具栏默认固定显示（= 历史行为）：升级后不会突然变成"工具栏不见了"
            toolbar_mode: "pinned".to_string(),
            // 空 = 没有需要恢复的 npm 全局目录（还没写过 prefix，或写的时候本来就没有）
            npm_prefix_prev: String::new(),
            // false = 没写过（旧版本装好的机器就是这两个默认值 → 卸载时不动那一行）
            npm_prefix_claimed: false,
            // 启动等待页默认有背景音乐（音量 60，能明确听见）；想安静的用户在首选项关掉
            startup_music_enabled: true,
            // 空 = 用内置曲（Web Audio 现场合成）；选了文件才走自选曲
            startup_music_path: String::new(),
            startup_music_volume: 60,
            // 空 = 没有「待激活」的 Python 桥接（见结构体字段注释）
            python_bridge_pending: String::new(),
            // OnlyOffice：端口默认 8080/3310（§3.3 的预检会对它们实际试绑）；
            // 三个字符串字段空 = 未安装 / 用默认 URL / 没有 pending
            office_docserver_port: 8080,
            office_doc_port: 3310,
            office_docserver_url: String::new(),
            office_install_dir: String::new(),
            office_bridge_pending: String::new(),
            // 空 = 没有「待注册」的插件包（见该字段注释；值是逗号分隔的包名列表）
            mst_pending: String::new(),
            // 0 = 老配置没记过注册时刻 —— 文案按「已生效」兼容处理（见 mst.rs effective）
            mst_registered_at: String::new(),
            // 空 = 没有「这次 pending 是给谁的」记录（老配置 / 从未写过）
            bridges_pending_profile: String::new(),
        }
    }
}

fn default_dsh_home_dir() -> String {
    let base = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().to_string());
    PathBuf::from(base)
        .join(".dsh")
        .to_string_lossy()
        .to_string()
}

/// 当前家目录是不是**默认值**（`%USERPROFILE%\.dsh`；大小写与尾分隔符不敏感，
/// 比较标准与 detect::home_key 同源 —— 不另立一把尺子）。
///
/// 这是「要不要写用户环境变量 DSH_HOME」这条**自动规则**的唯一判据（首选项没有开关）：
/// - 非默认 → 保存后把家目录写进 `HKCU\Environment\DSH_HOME`，让另外打开的终端里的
///   `dsh` 也用同一个家目录；
/// - 默认值 → 没什么可同步的（默认家目录本来就是 `dsh` 的回退目标），于是走"删值"，
///   按归属规则只删本程序写过的值（见 detect::plan_home_env）。
///
/// 入参应已过 `validate_home_dir`（那里的规范化与这里的比较键互不影响，裸值也能比对）。
pub fn is_default_home_dir(dir: &str) -> bool {
    detect::home_key(dir) == detect::home_key(&default_dsh_home_dir())
}

/// DSH / npm 进程的工作目录：家目录的上一级（如 C:\Users\<你>\.dsh -> C:\Users\<你>）。
///
/// 这里刻意做校验而不是返回裸字符串：cwd 决定 DSH（一个带文件/shell 工具的 Agent）
/// 从哪一层开始观察，也决定 npm 去哪个目录读 `./.npmrc`（一个 `.npmrc` 里的
/// `registry=` 就能把后续所有安装流量导向攻击者的源）。所以「家目录被改成别的盘/
/// 别的目录」不只是路径难看，而是能改变执行语义 —— 校验失败必须报错，不能静默兜底。
pub fn workspace_cwd(cfg: &Config) -> Result<String, String> {
    cwd_of_home(&cfg.dsh_home_dir)
}

/// 同上，但输入已是家目录串（便于校验后复用同一个规范化值）。
pub fn cwd_of_home(home_dir: &str) -> Result<String, String> {
    let home = validate_home_dir(home_dir)?;
    let parent = PathBuf::from(&home)
        .parent()
        .map(|p| p.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            std::env::var("USERPROFILE")
                .unwrap_or_else(|_| std::env::temp_dir().to_string_lossy().to_string())
        });
    // 家目录就贴在驱动器根下面（如 D:\dsh）时，父级就是驱动器根本身：
    // 让 DSH / npm 的 cwd 落在 `D:\` 会白送整个盘根的文件清单，
    // 但为此拒绝用户把家目录放在 `D:\dsh` 这种常见位置也不合理 —— 于是退一步，
    // 用家目录自己当工作目录（比原行为严格更安全，也不打扰正常用法）。
    if std::path::Path::new(&parent).components().count() <= 2 {
        return Ok(home);
    }
    Ok(parent)
}

// ---------- 路径安全策略（MEDIUM-3） ----------
//
// 为什么必须校验：配置里的这几个路径不是「只是个字符串」，它们各自是一个能力：
// - dsh_home_dir → DSH_HOME 环境变量、DSH 进程工作目录的父级（workspace_cwd）、
//   create_dir_all + settings.yaml / profiles\web\cordis.patch.yml 写入位置（本文件 sync_dsh_locale）、
//   以及 <home>\logs\dsh.log 的镜像写入位置（logger.rs）。
//   合起来就是「在家目录之外没有任何约束的任意目录创建 + 写文件」原语，
//   而且 cwd 落在哪里还决定了 DSH（一个有文件/shell 工具的 Agent）能看到什么。
// - dsh_path / npm_path → 实际被执行的文件。
// 而 config.json 是 %APPDATA% 下的明文文件，任何以本用户身份运行的进程都能写
// （恶意 npm postinstall、被提示词注入诱导而改了文件的 DSH 自己……），
// 程序又会在开机自启时静默按它执行 —— 所以「只在保存时校验」是不够的。
//
// 策略是黑名单式的（不是「必须在用户目录内」）：本仓库开发者的工作区就在 D:\，
// 强行白名单会误伤。规则：绝对路径、非 UNC、无 `..`、不落进系统/程序目录、
// 可执行文件还要「存在 + 扩展名白名单 + 不放临时目录」。

/// 大小写无关地判断 `p`（已规范化、小写）是否等于 `root` 或位于其下。
/// 按分隔符边界比较，避免 `C:\WEBSITE` 被判定在 `C:\W` 之下这类误判。
fn is_under(p_lower: &str, root_lower: &str) -> bool {
    if root_lower.is_empty() {
        return false;
    }
    p_lower == root_lower
        || (p_lower.starts_with(root_lower)
            && p_lower.as_bytes().get(root_lower.len()) == Some(&b'\\'))
}

/// 取环境变量并规范化成小写、去尾分隔符的形式；缺失或为空返回 None。
fn env_lower(var: &str) -> Option<String> {
    std::env::var(var)
        .ok()
        .map(|v| v.trim_end_matches(|c| c == '\\' || c == '/').to_ascii_lowercase())
        .filter(|v| !v.is_empty())
}

/// 不允许作为「家目录 / 日志与配置写入点」的系统位置。
/// 注意：程序路径不受此限制 —— Node.js 官方就装在 `C:\Program Files\nodejs\`。
fn system_roots() -> Vec<String> {
    let mut v: Vec<String> = ["SystemRoot", "windir", "ProgramFiles", "ProgramFiles(x86)", "ProgramData"]
        .iter()
        .filter_map(|k| env_lower(k))
        .collect();
    // 环境变量被清空/异常时的兜底：至少挡住最常识性的两个位置
    if v.is_empty() {
        v.push("c:\\windows".to_string());
        v.push("c:\\program files".to_string());
    }
    v
}

/// 形状校验：绝对路径、非 UNC、无 `..`，并返回规范化（统一 `\`、去掉 `.` 与重复分隔符）
/// 后的字符串。用 Path::components 完成，避免自己写字符串拼接出错的分支。
fn path_shape(field: &str, raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(i18n::fmt("err_path_empty", &[&field]));
    }
    // UNC：\\ 或 // 开头。写向远程共享会带出 NTLM 认证（凭据外泄/中继面），
    // 从远程共享加载可执行文件则在未强制 SMB 签名时等于把二进制交给网络对端。
    let flat = trimmed.replace('/', "\\");
    if flat.starts_with("\\\\") {
        return Err(i18n::fmt("err_path_unc", &[&field]));
    }
    let path = std::path::Path::new(trimmed);
    if !path.is_absolute() {
        return Err(i18n::fmt("err_path_relative", &[&field]));
    }
    let mut out = String::new();
    for comp in path.components() {
        match comp {
            std::path::Component::Prefix(p) => {
                out.push_str(&p.as_os_str().to_string_lossy().replace('/', "\\"))
            }
            std::path::Component::RootDir => out.push('\\'),
            std::path::Component::CurDir => {} // 丢掉 `.`
            std::path::Component::ParentDir => {
                // `..` 在校验时不该出现：先规范化再判断才是可靠的，
                // 所以这里直接拒绝，而不是折叠掉它（折叠会把 `C:\Windows\..\x` 洗白）
                return Err(i18n::fmt("err_path_traversal", &[&field]));
            }
            std::path::Component::Normal(n) => {
                // RootDir 已经补过一个 `\`，这里再无条件补就会得到 `C:\\Users` ——
                // 多一个分隔符会让下面所有 is_under() 前缀比较整体失效（黑名单形同虚设），
                // 所以必须先判断末尾再补。
                if !out.ends_with('\\') {
                    out.push('\\');
                }
                out.push_str(&n.to_string_lossy().replace('/', "\\"));
            }
        }
    }
    let norm = out.trim_end_matches('\\').to_string();
    if norm.is_empty() || norm.chars().all(|c| c == '\\') {
        return Err(i18n::fmt("err_path_root", &[&field]));
    }
    Ok(norm)
}

/// 校验「DSH 家目录」。返回规范化后的路径（调用方应使用返回值，不要再用原始串）。
pub fn validate_home_dir(raw: &str) -> Result<String, String> {
    let field = "dsh_home_dir";
    let norm = path_shape(field, raw)?;
    let lower = norm.to_ascii_lowercase();

    // 驱动器根（`C:` / `C:\`）与用户目录本身：会让 cwd 退化成 C:\ 或 C:\Users，
    // 等于把 DSH（一个带文件/shell 工具的 Agent）的工作目录推到能看见全体用户资料的位置。
    if lower.len() <= 2 || !lower.contains('\\') {
        return Err(i18n::fmt("err_path_root", &[&field]));
    }
    if let Some(prof) = env_lower("USERPROFILE") {
        // is_under(prof, lower) == lower 是 USERPROFILE 本身或它的祖先目录
        if is_under(&prof, &lower) {
            return Err(i18n::fmt("err_path_root", &[&field]));
        }
    }
    for root in system_roots() {
        if is_under(&lower, &root) {
            return Err(i18n::fmt("err_path_system", &[&field]));
        }
    }
    Ok(norm)
}

/// 校验「要执行的程序路径」的形状与位置：绝对路径、非 UNC、无 `..`、
/// 扩展名白名单、且不放在临时目录（临时目录是恶意软件的标准落点，
/// 也是可预测路径竞争的现场）。**不要求文件存在** —— 允许用户先把路径填好、
/// 之后再去装 Node/DSH（保存入口用这个，执行点用 validate_program_file）。
/// `field` 只用于报错文案，让 dsh_path / npm_path 各自报自己的名字。
pub fn validate_program_shape(field: &str, raw: &str) -> Result<String, String> {
    let norm = path_shape(field, raw)?;
    let ext = std::path::Path::new(&norm)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    // npm 还会生成同名无扩展 sh 脚本与 .ps1：.ps1 无法直接 CreateProcess，
    // 且会走「文件关联 + 执行策略」这条不可控的路，所以一并排除在白名单外。
    if !matches!(ext.as_str(), "exe" | "cmd" | "bat") {
        return Err(i18n::fmt("err_prog_ext", &[&norm]));
    }
    let lower = norm.to_ascii_lowercase();
    for var in ["TEMP", "TMP"] {
        if let Some(t) = env_lower(var) {
            if is_under(&lower, &t) {
                return Err(i18n::fmt("err_path_temp", &[&norm]));
            }
        }
    }
    Ok(norm)
}

/// 执行点用：形状合法 + 确实是一个存在的普通文件。
pub fn validate_program_file(field: &str, raw: &str) -> Result<String, String> {
    let norm = validate_program_shape(field, raw)?;
    let md = std::fs::metadata(&norm).map_err(|_| i18n::fmt("err_prog_missing", &[&norm]))?;
    if !md.is_file() {
        return Err(i18n::fmt("err_prog_missing", &[&norm]));
    }
    Ok(norm)
}

// ---------- 自选背景音乐（startup_music_path） ----------

/// 允许的音乐文件扩展名（小写比较）。
///
/// 取这五个是因为它们是 WebView2（Chromium 内核）**开箱即用**能解码的容器：
/// mp3 / wav / aac(m4a) / ogg(vorbis/opus) / flac。刻意不收 `.mka`、`.ape`、`.wma`、
/// `.mid` 之类：它们要么解不了，要么依赖本机安装的解码器 —— 那种文件会出现
/// 「路径有效、保存成功、启动页没声音」这种最难查的现象，只能在选择时就挡掉。
pub const MUSIC_EXTS: [&str; 5] = ["mp3", "wav", "m4a", "ogg", "flac"];

/// 单个音乐文件的大小上限：32 MiB。约等于一整首无损（FLAC 约 20~25 分钟）
/// 或十几首高码率 MP3，远超「启动等待页循环播放」这个用途所需，
/// 而把它卡住可以防止手滑选到一张整张专辑（几百 MB）把内存吃光。
pub const MUSIC_MAX_BYTES: u64 = 32 * 1024 * 1024;

/// 校验首选项里「自选音乐文件」的路径形状，返回规范化后的路径；
/// 空串是**合法**输入（= 用内置曲），原样返回空串。
///
/// 与程序路径共用 `path_shape` 的黑名单（绝对路径 / 非 UNC / 无 `..`），
/// 因为这个路径同样会**被程序读取**：config.json 是明文文件、能被本用户下任何进程改写，
/// 而程序开机自启时会按它读文件。这里不额外加「必须在用户目录内」的白名单 ——
/// 音乐放在 D 盘等位置很常见，强行限制只会误伤（理由与 MEDIUM-3 那段一致）。
///
/// **不要求文件存在**：与 dsh_path / npm_path 同款处理 —— 允许用户先把路径填好
/// （比如指向另一台机器 / 还没拷过来的文件），真正读文件的那一步
/// （process::read_startup_music）才校验存在性并给明确报错。
pub fn validate_music_path(raw: &str) -> Result<String, String> {
    let field = "startup_music_path";
    if raw.trim().is_empty() {
        return Ok(String::new());
    }
    let norm = path_shape(field, raw)?;
    let ext = PathBuf::from(&norm)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !MUSIC_EXTS.contains(&ext.as_str()) {
        return Err(i18n::fmt("err_music_ext", &[&norm]));
    }
    Ok(norm)
}

/// 音量收敛到 0~100。手改 config.json 能写进任何 u32，这里挡下来；
/// 保存入口与读取入口都调一次（前端输入框的 max 已经在挡，但那是界面，不是边界）。
pub fn clamp_music_volume(raw: u32) -> u32 {
    raw.min(100)
}

/// 引导安装时自定义目录的长度上限（字符数，不含结尾分隔符）。
/// 为什么不是直接放到 MAX_PATH：node.exe、npm、npm 生成的 `node_modules\.bin\*.cmd`
/// 都会在这个目录**之下**再建好几层；逼近 260 之后 MSI 会在装到一半时以
/// 「某个文件写不进去」这种看不出根因的方式失败。留足余量比事后猜谜划算。
const NODE_INSTALL_DIR_MAX_CHARS: usize = 200;

/// 同一把尺子也用在 DSH 的安装位置上：`<目录>\node_modules\@deepseek-ai\dsh\…`
/// 同样会往下再建好几层。
const NPM_PREFIX_MAX_CHARS: usize = 200;

/// 目录类校验的文案键。两套目录（Node 的安装目录 / DSH 的 npm 全局目录）**规则相同、
/// 文案不同**：报错里必须出现人能看懂的名字，而不是配置键名，而且要能分清是哪一次安装。
struct DirErrKeys {
    chars: &'static str,
    too_long: &'static str,
    drive: &'static str,
    system: &'static str,
    is_file: &'static str,
}

const NODE_DIR_ERR: DirErrKeys = DirErrKeys {
    chars: "err_node_dir_chars",
    too_long: "err_node_dir_too_long",
    drive: "err_node_dir_drive",
    system: "err_node_dir_system",
    is_file: "err_node_dir_is_file",
};

const NPM_DIR_ERR: DirErrKeys = DirErrKeys {
    chars: "err_prefix_chars",
    too_long: "err_prefix_too_long",
    drive: "err_prefix_drive",
    system: "err_prefix_system",
    is_file: "err_prefix_is_file",
};

/// Python 安装目录也用同一把尺子：标准库、`Lib\site-packages\…` 在它下面还要建好几层。
const PYTHON_INSTALL_DIR_MAX_CHARS: usize = 200;

/// 文案键按「哪一次安装」分开：`chars` / `drive` / `is_file` 三条与具体软件无关
/// （只用 {0}），直接复用 Node 那套；`too_long` / `system` 的正文里点名了 Node.js，
/// 必须给 Python 自己的两条，否则报错会把人指去 nodejs.org。
const PYTHON_DIR_ERR: DirErrKeys = DirErrKeys {
    chars: "err_node_dir_chars",
    too_long: "err_py_dir_too_long",
    drive: "err_node_dir_drive",
    system: "err_py_dir_system",
    is_file: "err_node_dir_is_file",
};

/// OnlyOffice 的安装目录：Inno Setup 系安装器，`/DIR=<路径>` 交给提权的
/// `onlyoffice-documentserver.exe`（§3.3 ④）。
///
/// 与 Python 刻意相反：**不额外禁整棵 `Program Files` 子树**——这是系统级整机
/// 安装（要走 UAC），官方默认位置就在 `C:\Program Files\ONLYOFFICE\` 下；
/// `validate_install_dir_common` 已经禁了「Program Files 根目录本身」，
/// 这里不再加码。长度上限与 Python 一致（200，§3.2）。
const OFFICE_INSTALL_DIR_MAX_CHARS: usize = 200;

const OFFICE_DIR_ERR: DirErrKeys = DirErrKeys {
    chars: "err_node_dir_chars",
    too_long: "err_office_dir_too_long",
    drive: "err_node_dir_drive",
    system: "err_office_dir_system",
    is_file: "err_node_dir_is_file",
};

/// 「某个目录马上要被安装器写入」的共用校验，返回规范化后的路径（调用方已挡掉空串）。
///
/// 为什么抽出来共用：Node 的安装目录（`INSTALLDIR` 交给提权的 MSI）与 DSH 的安装位置
/// （`--prefix` 交给 npm）面对的是**同一类风险** —— 都是「把别人的文件写进用户随手填的
/// 一个位置」，要挡的东西完全一样：驱动器根、Windows 非法字符、超长、不存在的盘符、
/// 系统目录、同名文件占位。两者只在「这个值会被谁执行」上有差别，那条差别留在各自的
/// 入口函数里（见 validate_npm_prefix）。
///
/// 但**不能照抄家目录那一套**，有两处刻意相反：
///   - `Program Files` 在那边是禁区，在这里是**官方默认位置**
///     （`C:\Program Files\nodejs`），必须放行；只禁止「恰好装到 `Program Files`
///     根目录」——那会把文件撒进程序目录本身；
///   - 家目录只关心「写自己的配置」，这里还要额外问两件只有安装器才在意的事：
///     盘符是否真实存在（否则 MSI 吐一个和路径无关的 1606/1601，npm 则是 ENOENT），
///     以及长度上限。
fn validate_install_dir_common(
    field: &str,
    raw: &str,
    max_chars: usize,
    keys: &DirErrKeys,
) -> Result<String, String> {
    // 形状校验复用 path_shape（绝对路径 / 非 UNC / 无 `..`）
    let norm = path_shape(field, raw)?;
    let lower = norm.to_ascii_lowercase();

    // 驱动器根。**`path_shape` 不管这一条**：`C:\` 会被它规范化成 `C:` 后原样放行
    // （家目录那边是靠 validate_home_dir 自己补的这一刀）。这里必须同样补上，
    // 否则 `INSTALLDIR=C:` 会让 node.exe 直接落进 C 盘的当前目录/根目录。
    if lower.len() <= 2 || !lower.contains('\\') {
        return Err(i18n::fmt("err_path_root", &[&field]));
    }

    // Windows 路径本身不允许 `< > " | ? *`，其中 `"` 还会破坏 msiexec 自己的参数解析
    // （属性值形如 `INSTALLDIR=D:\a"b` 时，引号会被当成值的边界）。
    // `:` 只允许出现在盘符那一位；此后的任何 `:` 都是非法写法（备用数据流）。
    for (i, c) in norm.char_indices() {
        if c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*') || (c == ':' && i != 1) {
            return Err(i18n::fmt(keys.chars, &[&norm]));
        }
    }

    let len = norm.chars().count();
    if len > max_chars {
        return Err(i18n::fmt(
            keys.too_long,
            &[&len.to_string(), &max_chars.to_string()],
        ));
    }

    // 盘符存在性。`path_shape` 已保证是绝对路径，首个字符就是盘符、第二位是 `:`
    // （UNC 与 `\\?\` 前缀都在上面被拒掉了）。不满足这个形状时不猜，直接跳过。
    if norm.as_bytes().get(1) == Some(&b':') {
        if let Some(letter) = norm.chars().next() {
            let root = format!("{}:\\", letter);
            if !std::path::Path::new(&root).exists() {
                return Err(i18n::fmt(keys.drive, &[&norm]));
            }
        }
    }

    // 系统目录：`Windows` / `ProgramData` 连同其子目录一律不行。
    for var in ["SystemRoot", "windir", "ProgramData"] {
        if let Some(root) = env_lower(var) {
            if is_under(&lower, &root) {
                return Err(i18n::fmt(keys.system, &[&norm]));
            }
        }
    }
    // 环境变量被清空/异常时的兜底（与 system_roots() 同一思路）。
    for root in ["c:\\windows", "c:\\programdata"] {
        if is_under(&lower, root) {
            return Err(i18n::fmt(keys.system, &[&norm]));
        }
    }
    // `Program Files` 只禁「根目录本身」，子目录（含官方的 nodejs）放行。
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(root) = env_lower(var) {
            if lower == root {
                return Err(i18n::fmt(keys.system, &[&norm]));
            }
        }
    }

    // 目标已存在但不是文件夹：安装器会在写第一个文件时失败，提前说清楚。
    let p = std::path::Path::new(&norm);
    if p.exists() && !p.is_dir() {
        return Err(i18n::fmt(keys.is_file, &[&norm]));
    }
    Ok(norm)
}

/// 校验「引导安装 Node.js 的自定义安装目录」，返回规范化后的路径。
///
/// 这个字符串不是「只是个字符串」：它最终会以 `INSTALLDIR=<路径>` 的形式交给
/// **提权的官方 MSI**（`msiexec /i node-*.msi INSTALLDIR=...`）。放任
/// `C:\Windows\System32` 就等于把 node.exe 与 npm 往系统目录里塞。规则见
/// `validate_install_dir_common`。
///
/// `raw` 为空 = 用户没填 = 用官方默认目录，返回 `Ok(None)`（这不是错误，
/// 也正是「升级后行为不变」的那条路径）。
pub fn validate_node_install_dir(raw: &str) -> Result<Option<String>, String> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    // 报错文案里要出现人能看懂的名字，而不是配置键名。
    let field = i18n::t("lbl_node_install_dir");
    Ok(Some(validate_install_dir_common(
        field,
        raw,
        NODE_INSTALL_DIR_MAX_CHARS,
        &NODE_DIR_ERR,
    )?))
}

/// 校验「引导安装 Python 的自定义安装目录」，返回规范化后的路径。
///
/// 与 Node 的安装目录（`validate_node_install_dir`）同一套规则：这个字符串最终会以
/// `TargetDir=<路径>` 的形式交给**官方 Python 安装程序**，放任 `C:\Windows\System32`
/// 就等于把 python.exe 与标准库往系统目录里塞。差别只在报错文案里提到的名字
/// （`lbl_python_install_dir`）与「Python 会往其下再建几层」这句解释。
///
/// `raw` 为空 = 用户没填 = 用 Python 官方默认目录，返回 `Ok(None)`（这不是错误，
/// 也正是「绝大多数人不动这一格」的那条路径）。
///
/// 比 Node 那条**多禁一整棵 `Program Files` 子树**（根目录本身 `validate_install_dir_common`
/// 已经禁了，这里连子目录一起禁）：本程序给 Python 传的是 `InstallAllUsers=0`——
/// 装给当前用户、**刻意不提权**（提权会把后台任务卡在 UAC 弹窗上）。这个权限下安装器
/// 根本写不进 `Program Files\...`，而报错会发生在几秒钟的下载与校验**之后**，
/// 且症状是「安装程序退出码 5 / 没落进你填的目录」——不看日志根本猜不到是权限。
/// 提前在这一步拦掉，比事后给一句指错原因的失败消息强。
pub fn validate_python_install_dir(raw: &str) -> Result<Option<String>, String> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let field = i18n::t("lbl_python_install_dir");
    let norm =
        validate_install_dir_common(field, raw, PYTHON_INSTALL_DIR_MAX_CHARS, &PYTHON_DIR_ERR)?;
    let lower = norm.to_ascii_lowercase();
    for var in ["ProgramFiles", "ProgramFiles(x86)"] {
        if let Some(root) = env_lower(var) {
            if is_under(&lower, &root) {
                return Err(i18n::fmt("err_py_dir_system", &[&norm]));
            }
        }
    }
    // 环境变量异常时的兜底（与 validate_install_dir_common 里那两行同一思路）
    for root in ["c:\\program files", "c:\\program files (x86)"] {
        if is_under(&lower, root) {
            return Err(i18n::fmt("err_py_dir_system", &[&norm]));
        }
    }
    Ok(Some(norm))
}

/// 校验「引导安装 OnlyOffice 的自定义安装目录」，返回规范化后的路径。
///
/// 与 Node/Python 同一把尺子（`validate_install_dir_common`），报错里点的是
/// OnlyOffice 自己的名字（`lbl_office_install_dir`）。**刻意不加** Python 那条
/// 「禁整棵 Program Files」的加码：OnlyOffice 的安装器要走 UAC 提权，官方默认
/// 位置就在 `C:\Program Files\ONLYOFFICE\` 下（§3.2）。
///
/// `raw` 为空 = 用户没填 = 用官方默认目录，返回 `Ok(None)`。
pub fn validate_office_install_dir(raw: &str) -> Result<Option<String>, String> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let field = i18n::t("lbl_office_install_dir");
    Ok(Some(validate_install_dir_common(
        field,
        raw,
        OFFICE_INSTALL_DIR_MAX_CHARS,
        &OFFICE_DIR_ERR,
    )?))
}


/// 校验「DSH 的安装位置」= npm 的**全局目录**（最终以 `--prefix <目录>` 交给 npm），
/// 返回规范化后的路径。
///
/// 规则与 Node 的安装目录相同（见 `validate_install_dir_common`），只多两条只有它需要的
/// 限制：
///   - 这个值会被我们自己成对加引号后**经 cmd.exe** 交给 `npm.cmd`，而 cmd 在双引号
///     内仍会展开 `%VAR%`、开启延迟展开时 `!` 另有含义、`"` 会破坏引号配对 —— 与
///     `validate_program_path` 同一套理由：**无法可靠转义，只能拒绝**；
///     （Node 那条走 msiexec 的 raw_arg，不经过 cmd.exe，所以不受这一条约束。）
///   - 它还会**写进 npm 的 `~/.npmrc`**（`prefix=` 一行，见 `apply_npm_prefix`），
///     而 npm 的 ini 解析器把 `#` / `;` 当作注释起点 —— 真机实测含它们的路径会被
///     **静默截断成另一个目录**，那正是「装到 A、卸载去 B」这类事故的温床。
///
/// `raw` 为空 = 不传 `--prefix`（由 npm 自己解析 prefix，行为与今天完全一致）。
pub fn validate_npm_prefix(raw: &str) -> Result<Option<String>, String> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let field = i18n::t("lbl_npm_prefix");
    let norm = validate_install_dir_common(field, raw, NPM_PREFIX_MAX_CHARS, &NPM_DIR_ERR)?;
    for c in norm.chars() {
        if c == '"' || c == '%' || c == '!' {
            return Err(i18n::fmt("err_prefix_cmd_chars", &[&norm, &c]));
        }
        if c == '#' || c == ';' {
            return Err(i18n::fmt("err_prefix_ini_chars", &[&norm, &c]));
        }
    }
    Ok(Some(norm))
}

/// 两个目录串是否指同一个目录（Windows 语义：忽略大小写与结尾分隔符）。
/// 用来回答「用户填的位置是不是就是配置文件里已有的那个」—— 是的话一个字节都不写。
/// 空串一律不算相等：别拿空路径去比较，那会把「没设置」误判成「已经是同一个」。
pub(crate) fn same_dir(a: &str, b: &str) -> bool {
    let na = a.trim().trim_end_matches(|c| c == '\\' || c == '/');
    let nb = b.trim().trim_end_matches(|c| c == '\\' || c == '/');
    !na.is_empty() && !nb.is_empty() && na.eq_ignore_ascii_case(nb)
}

// ---------- npm 缓存位置（首选项）与 `~/.npmrc` 的最小行编辑 ----------

/// npm 缓存目录的长度上限。**比另外两处（Node / npm 全局目录的 200）严格得多**，
/// 因为它下面还有一层内容寻址路径：真机实测
/// `_cacache/content-v2/sha512/xx/yy/<126 位十六进制>` 在缓存根之下有 **158 个字符**。
///
/// npm/Node 自己能处理超长路径（实测缓存根 151 字符、最深 309 仍照样写入成功），
/// 但 **Windows 的常规工具不能**：同一个目录用 PowerShell 的 `Remove-Item` 删就报
/// 「Could not find a part of the path …」，必须 `rmdir /s /q "\\?\…"` 才删得掉。
/// 缓存迟早要清（把缓存挪到别的盘，本来就是为了清理/腾空间），所以这里按 MAX_PATH
/// 倒推：100 + 158 = 258 < 260，保证资源管理器也走得进去、删得掉。
const NPM_CACHE_DIR_MAX_CHARS: usize = 100;

const NPM_CACHE_ERR: DirErrKeys = DirErrKeys {
    chars: "err_cache_chars",
    too_long: "err_cache_too_long",
    drive: "err_cache_drive",
    system: "err_cache_system",
    is_file: "err_cache_is_file",
};

/// 校验「npm 缓存位置」，返回规范化后的路径。
///
/// 规则与 `validate_install_dir_common` 相同（绝对路径 / 非 UNC / 无 `..` / 拒绝驱动器根 /
/// 盘符必须存在 / 非系统目录 / 非 `Program Files` 根 / 已存在时必须是目录），另加三条它独有的：
///   - 经 cmd.exe 交给 npm（`--cache`），所以 `% ! "` 必须拒绝（同 `validate_npm_prefix`）；
///   - 这个值还会**写进 npm 的 `~/.npmrc`**，而 npm 的 ini 解析器把 `#` / `;` 当作注释起点：
///     真机实测 `cache=D:\a#b` 读回来是 `D:\a` —— **静默指向另一个目录**，这种「写进去的值
///     与读出来的不一致」最难排查，所以直接拒绝，而不是自己发明转义；
///   - 长度上限只有 100（见 `NPM_CACHE_DIR_MAX_CHARS` 的实测依据）。
///
/// `raw` 为空 = 不动 npm 的缓存配置（连 `~/.npmrc` 里那一行都会被删掉）。
pub fn validate_npm_cache_dir(raw: &str) -> Result<Option<String>, String> {
    if raw.trim().is_empty() {
        return Ok(None);
    }
    let field = i18n::t("lbl_npm_cache_dir");
    let norm = validate_install_dir_common(field, raw, NPM_CACHE_DIR_MAX_CHARS, &NPM_CACHE_ERR)?;
    for c in norm.chars() {
        if c == '"' || c == '%' || c == '!' {
            return Err(i18n::fmt("err_cache_cmd_chars", &[&norm, &c]));
        }
        if c == '#' || c == ';' {
            return Err(i18n::fmt("err_cache_ini_chars", &[&norm, &c]));
        }
    }
    Ok(Some(norm))
}

/// 校验一个**源地址**（registry URL），返回规范化（trim）后的值。
///
/// 拒绝的都是「写进去与读出来不一致」或「会被截断」的形态：
///   - 非 http/https 开头：pnpm 会把任意字符串当源存起来，之后每一次安装都失败，
///     而且是在**用户点过按钮之后**的很久才暴露；
///   - 空格 / `#` / `;`：pnpm 的配置落盘在 ini 风格的 `auth.ini` 里，`#` 与 `;` 是
///     注释起点（与 npm 的 `~/.npmrc` 同一个坑，见 `validate_npm_cache_dir`），
///     空格则会让整行变成半个键 —— 这两种都会导致「写的值 ≠ 读回的值」。
///
/// 注意这里**不校验尾斜杠**：npm / pnpm 对带不带尾斜杠的源都认，而且目标值来自它们
/// 自己的 `config get`，属于它们自己写出的形态，我们只做护栏、不改写。
pub fn validate_registry_url(raw: &str) -> Result<String, String> {
    let v = raw.trim();
    if v.is_empty() {
        return Err(i18n::t("err_reg_url_empty").to_string());
    }
    if !v.starts_with("http://") && !v.starts_with("https://") {
        return Err(i18n::fmt("err_reg_url", &[&v]));
    }
    for c in v.chars() {
        if c.is_whitespace() || c == '#' || c == ';' {
            return Err(i18n::fmt("err_reg_url_char", &[&v, &c]));
        }
    }
    Ok(v.to_string())
}

/// 这一行是不是 npm 配置里的 `key` 键（行首 `#` / `;` 是注释，与 npm 的 ini 解析器一致）。
///
/// `cache` 与 `prefix` 两行共用它：两者都是「我们自己写进用户 `~/.npmrc` 的一行」，
/// 识别规则必须与 npm 的 ini 解析器一致 —— 认错一行，最小行编辑就会把用户的其它配置删掉。
fn is_npmrc_key_line(line: &str, key: &str) -> bool {
    let t = line.trim();
    if t.is_empty() || t.starts_with('#') || t.starts_with(';') {
        return false;
    }
    match t.split_once('=') {
        Some((k, _)) => k.trim().eq_ignore_ascii_case(key),
        None => false,
    }
}

/// 这一行是不是 npm 配置里的 `cache` 键。
fn is_npmrc_cache_line(line: &str) -> bool {
    is_npmrc_key_line(line, "cache")
}

/// 这一行是不是 npm 配置里的 `prefix` 键（= npm 的全局目录，DSH 就装在那里）。
fn is_npmrc_prefix_line(line: &str) -> bool {
    is_npmrc_key_line(line, "prefix")
}

/// 从 npm 用户配置（`~/.npmrc`）的内容里取出 `cache` 键的值；没有（或值为空）返回 None。
///
/// **不做引号处理**：我们的校验拒绝引号，而 npm 自己写值时也不加引号
/// （真机实测：带空格的路径就是裸写的，且能被原样读回；反倒是手写 `cache="D:\a b"`
/// 会被 npm 当成**相对路径**拼到当前目录上）。
pub fn npmrc_cache_value(content: &str) -> Option<String> {
    for line in content.lines() {
        if !is_npmrc_cache_line(line) {
            continue;
        }
        let t = line.trim();
        let v = match t.split_once('=') {
            Some((_, v)) => v.trim(),
            None => continue,
        };
        if !v.is_empty() {
            return Some(v.to_string());
        }
    }
    None
}

/// `~/.npmrc` 的**最小行编辑**：只增删/替换 `cache` 这一行，其余内容（注释、token、
/// registry…）逐字保留，并保持原文件的行尾风格（CRLF / LF）与「结尾有没有换行」。
///
/// 为什么不调 `npm config set cache`：真机实测 npm 的 ini writer **不保留注释** ——
/// 用它写一次，文件里的 `# …` 注释行直接消失（其余键会保留）。那是用户的文件，
/// 我们只该动自己那一行、并且用现有的原子替换落盘（`write_atomic`）。
pub fn edit_npmrc_cache(content: &str, desired: Option<&str>) -> String {
    let eol = if content.contains("\r\n") { "\r\n" } else { "\n" };
    let had_final_newline = content.ends_with('\n');
    let mut lines: Vec<String> = Vec::new();
    for line in content.lines() {
        if is_npmrc_cache_line(line) {
            continue;
        }
        lines.push(line.to_string());
    }
    if let Some(d) = desired {
        lines.push(format!("cache={}", d));
    }
    let mut out = lines.join(eol);
    if !out.is_empty() && had_final_newline {
        out.push_str(eol);
    }
    out
}

/// 「npm 缓存位置」落盘的几种结局（上层据此拼一条能说清「到底动没动」的提示）。
pub enum NpmCacheOutcome {
    /// 配置里本来就是它（或本来就没设置、用户也没要求设置）——一个字节都没动
    Unchanged(Option<String>),
    /// 已写入 `cache=<目录>`
    Written(String),
    /// 已删掉 `cache` 行（回到 npm 的默认位置），带上被删掉的原值
    Removed(String),
}

/// 把「npm 缓存位置」应用到 npm 自己的用户配置文件（`~/.npmrc`）。
///
/// `desired = None`（设置页留空）= 删掉 `cache` 行，回到 npm 的默认位置。
/// 缓存目录本身**不由我们创建**：npm 会自己建（真机实测：指向一个还不存在的目录也能装上），
/// 我们越俎代庖反而会留下一个空目录。
pub fn apply_npm_cache(desired: Option<&str>) -> Result<NpmCacheOutcome, String> {
    let path = match detect::npm_userconfig_path() {
        Some(p) => p,
        None => return Err(i18n::t("err_npmrc_nopath").to_string()),
    };
    let exists = path.is_file();
    // 文件不存在 + 用户也没要求设置：什么都不做，连文件都不建
    if !exists && desired.is_none() {
        return Ok(NpmCacheOutcome::Unchanged(None));
    }
    let content = if exists {
        // 读不成 UTF-8 就如实报错并**什么都不改**：宁可不生效，也不要把用户的
        // token / registry 配置按错误的编码重写一遍
        std::fs::read_to_string(&path).map_err(|e| {
            i18n::fmt(
                "err_npmrc_read",
                &[&path.display().to_string(), &e.to_string()],
            )
        })?
    } else {
        String::new()
    };
    let current = npmrc_cache_value(&content);
    let unchanged = match (current.as_deref(), desired) {
        (Some(c), Some(d)) => same_dir(c, d),
        (None, None) => true,
        _ => false,
    };
    if unchanged {
        return Ok(NpmCacheOutcome::Unchanged(current));
    }
    let next = edit_npmrc_cache(&content, desired);
    write_atomic(&path, next.as_bytes()).map_err(|e| {
        i18n::fmt(
            "err_npmrc_write",
            &[&path.display().to_string(), &e.to_string()],
        )
    })?;
    Ok(match desired {
        Some(d) => NpmCacheOutcome::Written(d.to_string()),
        None => NpmCacheOutcome::Removed(current.unwrap_or_default()),
    })
}

// ---------- npm 全局目录（prefix）与 `~/.npmrc` 的最小行编辑 ----------
//
// 为什么 DSH 的「安装位置」也必须落到 npm 自己的配置里：
//
// 装 DSH 时命令行上传的 `--prefix <目录>` 是**一次性**的 —— npm 只把它当本次命令的
// 全局目录，从不写进任何配置。于是机器上出现两个「全局目录」：DSH 实际躺在 `--prefix`
// 指的那个目录里，而 npm 自己解析出来的仍是默认的 `%APPDATA%\npm`。后果是用户装完之后
// 「卸载不掉」：`npm uninstall -g @deepseek-ai/dsh` 去默认目录里找，那里根本没有这个包，
// npm 平静地报一句「up to date」，D:\…\npm 里的 dsh / dsh.cmd / dsh.ps1 与
// node_modules\@deepseek-ai\dsh 全部留下（真机现场）。用户只能自己发现并
// `set npm_config_prefix=<目录>` 才能删掉。
//
// 所以把用户选的位置**写进 npm 用户级配置**（`~/.npmrc` 的 `prefix=` 一行）：
// 从此 npm 自己解析出的全局目录就是它，卸载 / 更新 / 全局包列表 / 终端里的 npm
// 全部指向同一处。与首选项「npm 缓存位置」写 `cache=` 用的是同一套最小行编辑。

/// 从 npm 用户配置（`~/.npmrc`）的内容里取出 `prefix` 键的值；没有（或值为空）返回 None。
///
/// 与 `npmrc_cache_value` 同一套取值规则（含「不加引号」的理由）。
pub fn npmrc_prefix_value(content: &str) -> Option<String> {
    for line in content.lines() {
        if !is_npmrc_prefix_line(line) {
            continue;
        }
        let t = line.trim();
        let v = match t.split_once('=') {
            Some((_, v)) => v.trim(),
            None => continue,
        };
        if !v.is_empty() {
            return Some(v.to_string());
        }
    }
    None
}

/// `~/.npmrc` 的**最小行编辑**：只增删/替换 `prefix` 这一行，其余内容（注释、token、
/// registry、cache…）逐字保留，并保持原文件的行尾风格与「结尾有没有换行」。
///
/// 与 `edit_npmrc_cache` 逐条同款（含「为什么不调 `npm config set prefix`」的理由：
/// 真机实测 npm 的 ini writer 会把文件里的注释吃掉）。
pub fn edit_npmrc_prefix(content: &str, desired: Option<&str>) -> String {
    let eol = if content.contains("\r\n") { "\r\n" } else { "\n" };
    let had_final_newline = content.ends_with('\n');
    let mut lines: Vec<String> = Vec::new();
    for line in content.lines() {
        if is_npmrc_prefix_line(line) {
            continue;
        }
        lines.push(line.to_string());
    }
    if let Some(d) = desired {
        lines.push(format!("prefix={}", d));
    }
    let mut out = lines.join(eol);
    if !out.is_empty() && had_final_newline {
        out.push_str(eol);
    }
    out
}

/// 「npm 全局目录」落盘的几种结局（上层据此说清「到底动没动」）。
/// 与 `NpmCacheOutcome` 同形，理由相同：`Unchanged(None)` 与 `Unchanged(Some(_))`
/// 是两种不同的现实（「本来就没设置」vs「本来就是它」），提示语不该混为一谈。
///
/// **每个结局都带 `previous`**：写之前 npm 原来解析出的值。卸载时要靠它原路退回
/// —— 那行 `prefix=` 是我们替用户写的，直接删掉会把「用户本来自己配过 prefix」的
/// 机器悄悄改回默认目录，那些机器上**其它**全局包会集体「找不到」。
pub enum NpmPrefixOutcome {
    /// 配置里本来就是它（或本来就没设置、用户也没要求设置）——一个字节都没动
    Unchanged {
        previous: Option<String>,
    },
    /// 已写入 `prefix=<目录>`
    Written {
        previous: Option<String>,
    },
    /// 已删掉 `prefix` 行（回到 npm 的默认全局目录）
    Removed {
        previous: Option<String>,
    },
}

impl NpmPrefixOutcome {
    /// 写之前 npm 原来解析出的全局目录（没有 = 配置里本来没有这一行）。
    pub fn previous(&self) -> Option<&str> {
        match self {
            NpmPrefixOutcome::Unchanged { previous }
            | NpmPrefixOutcome::Written { previous }
            | NpmPrefixOutcome::Removed { previous } => previous.as_deref(),
        }
    }

    /// 本次是否真的改了 npm 的配置（上层据此决定要不要提示）。
    pub fn changed(&self) -> bool {
        !matches!(self, NpmPrefixOutcome::Unchanged { .. })
    }
}

/// 把「npm 全局目录」应用到 npm 自己的用户配置文件（`~/.npmrc`）。
///
/// 调用点是**引导安装 DSH 之前**（见 process.rs::setup_install_dsh）：先在 npm 自己的
/// 配置里把全局目录定下来，再让 npm 去装 —— 顺序反过来的话，万一写配置失败，用户就得到
/// 一个「装好了但卸载不掉」的现场（正是这次要修的 bug）。
///
/// `desired = None`（清空安装位置）= 删掉 `prefix` 行，npm 回到默认全局目录。
/// 目录本身**不由我们创建**（与缓存那条同一纪律：那是 npm 的事，调用方另有 create_dir_all）。
pub fn apply_npm_prefix(desired: Option<&str>) -> Result<NpmPrefixOutcome, String> {
    let path = match detect::npm_userconfig_path() {
        Some(p) => p,
        None => return Err(i18n::t("err_npmrc_nopath_prefix").to_string()),
    };
    let exists = path.is_file();
    // 文件不存在 + 也没有要写的位置：什么都不做，连文件都不建
    if !exists && desired.is_none() {
        return Ok(NpmPrefixOutcome::Unchanged { previous: None });
    }
    let content = if exists {
        // 读不成 UTF-8 就如实报错并**什么都不改**：宁可不生效，也不要把用户的
        // token / registry 配置按错误的编码重写一遍
        std::fs::read_to_string(&path).map_err(|e| {
            i18n::fmt(
                "err_npmrc_read",
                &[&path.display().to_string(), &e.to_string()],
            )
        })?
    } else {
        // 家目录可能存在、`~/.npmrc` 还不存在：write_atomic 只在**目标所在目录**里
        // 建临时文件，目录缺失会失败，所以先把家目录建出来（它本来就该在）。
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        String::new()
    };
    let previous = npmrc_prefix_value(&content);
    let unchanged = match (previous.as_deref(), desired) {
        (Some(c), Some(d)) => same_dir(c, d),
        (None, None) => true,
        _ => false,
    };
    if unchanged {
        return Ok(NpmPrefixOutcome::Unchanged { previous });
    }
    let next = edit_npmrc_prefix(&content, desired);
    write_atomic(&path, next.as_bytes()).map_err(|e| {
        i18n::fmt(
            "err_npmrc_write",
            &[&path.display().to_string(), &e.to_string()],
        )
    })?;
    Ok(match desired {
        Some(_) => NpmPrefixOutcome::Written { previous },
        None => NpmPrefixOutcome::Removed { previous },
    })
}

/// 记下「写 `~/.npmrc` 的 `prefix=` 之前 npm 原来解析出的全局目录」，供卸载时原路退回
/// （`~/.npmrc` 与 config.json 不是一回事：前者是 npm 自己的配置，后者是我们的记忆，
/// 恢复时需要的那条信息只能存在我们自己这边）。传 None = 写的时候本来就没有这一行。
///
/// 同时把 `npm_prefix_claimed` 置 true：那是「这一行确实是本程序写的」的标志，
/// 只有 claimed = true 的机器，卸载时才允许碰 `~/.npmrc` 里那一行。
pub fn set_npm_prefix_prev(app: &AppHandle, prev: Option<&str>) -> Result<(), String> {
    write_config_key(app, "npm_prefix_prev", prev.unwrap_or(""))?;
    write_config_bool(app, "npm_prefix_claimed", true)
}

/// 只改 config.json 里的一个**布尔**键（读取-修改-写回，同 `write_config_key`）。
///
/// 单独一个函数而不是复用字符串版：`write_config_key` 把值写成 JSON 字符串，
/// 而布尔字段写成 `"true"` 之后 `serde` 反序列化会失败 —— 那样整个 config.json
/// 加载失败、所有设置回落到默认值（比这个开关本身重要得多的事故）。
fn write_config_bool(app: &AppHandle, key: &str, value: bool) -> Result<(), String> {
    let dir = config_dir(app);
    std::fs::create_dir_all(&dir)
        .map_err(|e| i18n::fmt("err_cfg_dir", &[&dir.display().to_string(), &e.to_string()]))?;
    let path = config_path(app);
    let mut root = serde_json::to_value(load(app)).unwrap_or_default();
    if !root.is_object() {
        root = serde_json::to_value(Config::default()).unwrap_or_default();
    }
    root[key] = serde_json::Value::Bool(value);
    let text = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    write_atomic(&path, text.as_bytes())
        .map_err(|e| i18n::fmt("err_cfg_write", &[&path.display().to_string(), &e.to_string()]))
}

/// 外观值归一化：只接受 light / dark / system，其余（含手改的非法值）回落 system。
pub fn normalize_appearance(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "light" => "light",
        "dark" => "dark",
        _ => "system",
    }
}

/// 工具栏模式归一化：只接受 pinned / auto，其余（含老配置缺字段、手改的非法值）
/// 一律回落 **pinned** —— 那是历史行为，升级后工具栏不会莫名消失。
/// 顺手接受 auto-hide / auto_hide 这类等价写法，免得前端换个拼法就被静默忽略。
pub fn normalize_toolbar_mode(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().replace('_', "-").as_str() {
        "auto" | "auto-hide" | "autohide" => "auto",
        _ => "pinned",
    }
}

/// 把界面语言同步进 DSH 的配置。
///
/// DSH 0.2.x 起 `settings.yaml` 不再被读取（其 lib 里已无一处引用）：locale /
/// ui-theme 偏好迁到了 **profile 的 `cordis.patch.yml`**（顶层 YAML 数组，
/// `- id: locale` 条目）。这里**两个文件都写**：patch 文件给新版 DSH；
/// `<家目录>\settings.yaml` 的扁平块照旧写出，旧版 DSH（latest 通道）依旧联动。
/// 任一失败都会如实报错 —— 只报其一，会让「看起来成功」的那侧掩盖另一侧。
pub fn sync_dsh_locale(home_dir: &str, profile: &str, language: &str) -> Result<(), String> {
    let pref = if language.eq_ignore_ascii_case("en") { "en" } else { "zh" };
    write_dsh_preference(home_dir, profile, "locale", "@deepseek-ai/dsh-client-locale", pref)
}

/// 把外观同步进 DSH 的配置（同 sync_dsh_locale 的双写策略）。
/// 注意：新版 DSH 的补丁层在启动时解析、lib 里没有任何文件监视器 —— 只有旧版
/// DSH 的 settings-file 提供器才做实时热加载。对新版 DSH，主题在其下次启动后生效。
pub fn sync_dsh_theme(home_dir: &str, profile: &str, appearance: &str) -> Result<(), String> {
    write_dsh_preference(
        home_dir,
        profile,
        "ui-theme",
        "@deepseek-ai/dsh-client-ui-theme",
        normalize_appearance(appearance),
    )
}

/// 双写：新版 DSH 读 profile 的 cordis.patch.yml，旧版读家目录的 settings.yaml。
/// 两个落点写的是同一个键（`preference`），值也一致。
fn write_dsh_preference(
    home_dir: &str,
    profile: &str,
    id: &str,
    name: &str,
    pref: &str,
) -> Result<(), String> {
    let home = validate_home_dir(home_dir)?;
    let patch = sync_patch_preference(&dsh_profile_dir(&home, profile), id, name, pref);
    let legacy = sync_dsh_setting(&home, id, pref);
    match (patch, legacy) {
        (Ok(()), Ok(())) => Ok(()),
        (patch, legacy) => {
            let mut errs: Vec<String> = Vec::new();
            if let Err(e) = patch {
                errs.push(e);
            }
            if let Err(e) = legacy {
                errs.push(e);
            }
            Err(errs.join("; "))
        }
    }
}

/// 把 `preference: <pref>` 写入 `<DSH 家目录>\settings.yaml` 的 `<block>:` 块
/// （最小侵入式行编辑，locale 与 ui-theme 共用）。
/// - 已有 `<block>:` 块与 `preference:` 行 → 仅替换该行；
/// - 有 `<block>:` 块但没有 preference → 在块首插入；
/// - 完全没有 → 文件末尾追加 `<block>:\n  preference: <pref>` 块；
/// - 文件不存在 → 创建仅含该块的新文件。
/// 其余行（含 ui-theme 块的 fontSize 等同级键）原样保留，不引入 YAML 解析依赖。
fn sync_dsh_setting(home_dir: &str, block: &str, pref: &str) -> Result<(), String> {
    // 这里是一个真实的「建目录 + 写文件」出口，而且 set_language 命令会带着
    // 磁盘上读来的 home_dir 直接走到这里（没经过保存入口），所以在此独立校验。
    let dir = PathBuf::from(validate_home_dir(home_dir)?);
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {}", dir.display(), e))?;
    let path = dir.join("settings.yaml");
    let content = if path.is_file() {
        std::fs::read_to_string(&path).map_err(|e| format!("{}: {}", path.display(), e))?
    } else {
        String::new()
    };

    let block_key = format!("{block}:");
    let lines: Vec<&str> = content.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + 4);
    let mut found_block = false;
    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i];
        // 顶层 `<block>:` 键（行首无缩进、去掉尾部空白后恰为该键）
        if line.trim_end() == block_key.as_str() && !line.starts_with(' ') && !line.starts_with('\t') {
            found_block = true;
            out.push(line.to_string());
            i += 1;
            // 收集该键的缩进子块（含空行/注释），并在其中替换/插入 preference
            let mut sub: Vec<String> = Vec::new();
            let mut replaced = false;
            while i < lines.len() {
                let bl = lines[i];
                if bl.trim().is_empty() {
                    sub.push(bl.to_string());
                    i += 1;
                    continue;
                }
                if !bl.starts_with(' ') && !bl.starts_with('\t') {
                    break; // 到达下一个顶层键
                }
                if bl.trim_start().starts_with("preference:") {
                    sub.push(format!("  preference: {}", pref));
                    replaced = true;
                } else {
                    sub.push(bl.to_string());
                }
                i += 1;
            }
            if !replaced {
                sub.insert(0, format!("  preference: {}", pref));
            }
            out.extend(sub);
            continue;
        }
        out.push(line.to_string());
        i += 1;
    }
    if !found_block {
        if !out.is_empty() && !out.last().map(|l| l.trim().is_empty()).unwrap_or(true) {
            out.push(String::new());
        }
        out.push(block_key);
        out.push(format!("  preference: {}", pref));
    }
    let mut text = out.join("\n");
    if !text.ends_with('\n') {
        text.push('\n');
    }
    // 原子替换（L-6）：settings.yaml 是 DSH 自己在读的文件，半截内容会被它读进去
    write_atomic(&path, text.as_bytes()).map_err(|e| format!("{}: {}", path.display(), e))?;
    Ok(())
}

// ---------- Profile：当前激活的 profile 名 ----------

/// 从配置里取「实际要用的 profile 名」：空 / 非法一律回落到 `"web"`。
///
/// 为什么非法值也回落而不是报错：这个函数在 `load()` 里就被调用（读主题等），
/// 一条被手改坏的配置不该让整个程序打不开。日志侧由调用方按需记一条。
///
/// 这是全程序**唯一**的 profile 事实来源：凡是要知道「现在跑的是哪个 profile」，
/// 都来问这里，不要去看目录里有什么再猜（猜错就是第二套事实，见方案 §4.1）。
pub fn active_profile(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return "web".to_string();
    }
    match crate::profiles::validate_boot_name(t) {
        Ok(()) => t.to_string(),
        Err(_) => "web".to_string(),
    }
}

// ---------- profile 的 cordis.patch.yml（DSH 0.2.x 的偏好层） ----------

/// profile 目录（`cordis.patch.yml` 所在）：`<home>/profiles/<profile>`。
///
/// 刻意**不再**优先读 `DSH_PROFILE_DIR` 环境变量，也不再遍历 `web` / `default` 看谁在：
/// 启动器自己决定跑哪个 profile，而那个环境变量可能来自别的应用（官方 Electron 桌面端
/// 就会把它指向自己的 profile），跟着走会把语言/主题写进**别人**的目录。猜目录同理 ——
/// 猜错就等于造出第二套事实来源。这里只认启动器已经定下来的 profile。
fn dsh_profile_dir(home_dir: &str, profile: &str) -> PathBuf {
    PathBuf::from(home_dir).join("profiles").join(profile)
}

/// 一个顶层条目在 patch 文件里的定位结果。
/// `end` 不含（下一条目首行或 EOF）；`config_line` / `preference_line` 缺失时为 None。
struct PatchEntryPos {
    start: usize,
    end: usize,
    key_indent: usize,
    config_line: Option<usize>,
    preference_line: Option<usize>,
}

/// 在顶层 YAML 数组里定位 `- id: <id>` 条目（列 0 的数组项；嵌套的缩进 `- `
/// 一律不算 —— 真实文件里 providers 的 models 列表全是缩进的 `- id:`）。
/// `config:` 优先按「与条目键同级」匹配，退而求其次接受条目内更深缩进的
/// 同名键 —— 防止手改过的文件被误判成「没有 config 块」而插出重复键。
fn locate_patch_entry(lines: &[&str], id: &str) -> Option<PatchEntryPos> {
    let indent = |line: &str| line.len() - line.trim_start().len();
    let is_entry_start = |line: &str| -> bool {
        let Some(rest) = line.strip_prefix("- ") else {
            return false;
        };
        let Some(rest) = rest.strip_prefix("id:") else {
            return false;
        };
        let rest = match rest.find('#') {
            Some(p) => &rest[..p],
            None => rest,
        };
        rest.trim() == id
    };
    let mut start = None;
    for (i, raw) in lines.iter().enumerate() {
        // 首行可能带 BOM：只影响第一行的匹配，比较前剥掉（重建时原样保留）
        let line: &str = if i == 0 {
            raw.trim_start_matches('\u{feff}')
        } else {
            *raw
        };
        if is_entry_start(line) {
            start = Some(i);
            break;
        }
    }
    let s = start?;
    let mut end = lines.len();
    for (j, l) in lines.iter().enumerate().skip(s + 1) {
        if l.starts_with("- ") {
            end = j;
            break;
        }
    }
    let key_indent = lines[s + 1..end]
        .iter()
        .find(|l| !l.trim().is_empty())
        .map(|l| indent(l))
        .unwrap_or(2);
    let config_line = lines[s + 1..end]
        .iter()
        .position(|l| !l.trim().is_empty() && l.trim() == "config:" && indent(l) == key_indent)
        .or_else(|| {
            lines[s + 1..end]
                .iter()
                .position(|l| l.trim() == "config:" && indent(l) > 0)
        })
        .map(|p| s + 1 + p);
    let preference_line = config_line.and_then(|k| {
        let ci = indent(lines[k]);
        lines[k + 1..end]
            .iter()
            .take_while(|l| l.trim().is_empty() || indent(l) > ci)
            .position(|l| l.trim_start().starts_with("preference:"))
            .map(|p| k + 1 + p)
    });
    Some(PatchEntryPos {
        start: s,
        end,
        key_indent,
        config_line,
        preference_line,
    })
}

/// 在 patch 文件文本里写入（或更新）`id` 条目的 `config.preference`。
/// 替换 / 插入 / 追加三选一，**条目之外的每一行逐字保留** —— 这是 DSH 自己在
/// 维护的文件（providers、apiKeyEnv、注释都在里面），任何多余的重排都会被
/// DSH 侧的下一次写入放大。
fn upsert_patch_entry(content: &str, id: &str, name: &str, pref: &str) -> String {
    let lines: Vec<&str> = content.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len() + 5);
    match locate_patch_entry(&lines, id) {
        Some(pos) => {
            for l in &lines[..pos.start] {
                out.push((*l).to_string());
            }
            out.push(lines[pos.start].to_string());
            match (pos.config_line, pos.preference_line) {
                (Some(_), Some(p)) => {
                    // 已有 preference：只换那一行，保留它自己的缩进
                    for l in &lines[pos.start + 1..p] {
                        out.push((*l).to_string());
                    }
                    let lead = &lines[p][..lines[p].len() - lines[p].trim_start().len()];
                    out.push(format!("{}preference: {}", lead, pref));
                    for l in &lines[p + 1..] {
                        out.push((*l).to_string());
                    }
                }
                (Some(k), None) => {
                    // config: 块内没有 preference：插到 config: 行之后，
                    // 缩进取块内首个非空行的缩进（块为空时用键缩进 + 2）
                    for l in &lines[pos.start + 1..=k] {
                        out.push((*l).to_string());
                    }
                    let ins: String = lines[k + 1..pos.end]
                        .iter()
                        .find(|l| !l.trim().is_empty())
                        .map(|l| l[..l.len() - l.trim_start().len()].to_string())
                        .unwrap_or_else(|| " ".repeat(pos.key_indent + 2));
                    out.push(format!("{}preference: {}", ins, pref));
                    for l in &lines[k + 1..] {
                        out.push((*l).to_string());
                    }
                }
                (None, _) => {
                    // 条目存在但没有 config: 块：把整块补在条目末尾（下一条目之前）
                    for l in &lines[pos.start + 1..pos.end] {
                        out.push((*l).to_string());
                    }
                    let ws = " ".repeat(pos.key_indent);
                    out.push(format!("{}config:", ws));
                    out.push(format!(
                        "{}preference: {}",
                        " ".repeat(pos.key_indent + 2),
                        pref
                    ));
                    for l in &lines[pos.end..] {
                        out.push((*l).to_string());
                    }
                }
            }
        }
        None => {
            // 条目不存在：文件末尾追加（全新文件附一行说明头）
            //
            // ⚠ DSH 建**空** patch 层时写的是一行 `[]`（空数组占位）。那一行不是
            // 「没有内容」，它是「有一个空数组」——直接在它后面追加条目会得到
            // `[]` + `- id: …`，顶层就不再是一个合法 YAML 数组了，DSH 会整个拒收：
            //   Error: failed to parse overlay …/cordis.patch.yml:
            //          YAMLException: end of the stream or a document separator is expected
            // （真机实证，2026-12-11：新建 profile 后 DSH 起不来就是这个原因。）
            // 所以追加前先把那个占位行去掉，让文件回到「只有注释头」的状态。
            let body: Vec<&str> = lines
                .iter()
                .copied()
                .filter(|l| l.trim() != "[]")
                .collect();
            for l in &body {
                out.push((*l).to_string());
            }
            if body.iter().all(|l| l.trim().is_empty()) {
                out.push(
                    "# 由 DSH Desktop 写入：本 profile 的 locale / ui-theme 偏好；其余条目请交给 DSH 自己的设置页维护。"
                        .to_string(),
                );
            } else if out.last().map(|l| !l.trim().is_empty()).unwrap_or(false) {
                out.push(String::new());
            }
            out.push(format!("- id: {}", id));
            out.push(format!("  name: \"{}\"", name));
            out.push("  config:".to_string());
            out.push(format!("    preference: {}", pref));
        }
    }
    let mut text = out.join("\n");
    if !text.ends_with('\n') {
        text.push('\n');
    }
    text
}

/// 写 profile 的 cordis.patch.yml：目录不存在就建，文件不存在就建（仅含该条目）。
fn sync_patch_preference(
    profile_dir: &Path,
    id: &str,
    name: &str,
    pref: &str,
) -> Result<(), String> {
    std::fs::create_dir_all(profile_dir)
        .map_err(|e| format!("{}: {}", profile_dir.display(), e))?;
    let path = profile_dir.join("cordis.patch.yml");
    let content = if path.is_file() {
        std::fs::read_to_string(&path).map_err(|e| format!("{}: {}", path.display(), e))?
    } else {
        String::new()
    };
    let text = upsert_patch_entry(&content, id, name, pref);
    // 原子替换（L-6），与 settings.yaml 的写入同一纪律：半截 patch 文件 DSH 会整个拒收
    write_atomic(&path, text.as_bytes()).map_err(|e| format!("{}: {}", path.display(), e))?;
    Ok(())
}

/// 从 profile 的 cordis.patch.yml 读 `id` 条目的 preference（去引号后的原值）。
/// 文件 / 条目 / 键任一缺失 → None，调用方自行决定回落。
fn read_patch_preference(profile_dir: &Path, id: &str) -> Option<String> {
    let content = std::fs::read_to_string(profile_dir.join("cordis.patch.yml")).ok()?;
    let lines: Vec<&str> = content.lines().collect();
    let pos = locate_patch_entry(&lines, id)?;
    let p = pos.preference_line?;
    let v = lines[p].trim_start().strip_prefix("preference:")?.trim();
    let v = match v.find('#') {
        Some(i) => v[..i].trim(),
        None => v,
    };
    Some(v.trim_matches('"').trim_matches('\'').to_string())
}

/// 从 DSH 的配置读取 ui-theme preference（light/dark/system）。
/// 仅用于「老配置没有 appearance 字段时继承 DSH 现有主题」：文件缺失、块缺失、
/// 值非法一律返回 None（调用方保持自己的默认值），绝不在此处写盘。
/// 新版 DSH（0.2.x）读 profile 的 cordis.patch.yml；旧版读 `<家目录>\settings.yaml`。
pub fn read_dsh_theme(home_dir: &str, profile: &str) -> Option<String> {
    let home = home_dir.trim();
    if home.is_empty() {
        return None; // 未配置家目录：绝不回退到相对路径去读进程 CWD 里的同名文件
    }
    // 新版 DSH：patch 层的 ui-theme 条目。条目存在但值认不出 → 按无现有主题处理、
    // 不再回落 settings.yaml —— 那一侧属于旧版 DSH，两套值可能各自漂移。
    if let Some(v) = read_patch_preference(&dsh_profile_dir(home, profile), "ui-theme") {
        return match normalize_appearance(&v) {
            "system" if !v.eq_ignore_ascii_case("system") => None,
            other => Some(other.to_string()),
        };
    }
    let path = PathBuf::from(home).join("settings.yaml");
    let content = std::fs::read_to_string(&path).ok()?;
    let mut in_block = false;
    for line in content.lines() {
        let trimmed = line.trim_end();
        if !line.starts_with(' ') && !line.starts_with('\t') {
            in_block = trimmed == "ui-theme:";
            continue;
        }
        if !in_block {
            continue;
        }
        if let Some(rest) = line.trim().strip_prefix("preference:") {
            let value = rest.trim().trim_matches(|c| c == '\'' || c == '"').trim();
            return match normalize_appearance(value) {
                // settings.yaml 里写了认不出的值：按无现有主题处理，不继承
                "system" if !value.eq_ignore_ascii_case("system") => None,
                v => Some(v.to_string()),
            };
        }
    }
    None
}

/// 用自动检测结果补全缺失/失效的路径。
/// 仅在内存中生效，不回写配置文件——用户手动保存过的有效路径永远优先。
///
/// `pub(crate)`：除加载外，`save_config` 也要用它（首选项不再提供这两个路径的输入框，
/// 前端可能带回空值 —— 保存前按本机环境补一次，与加载时的行为一致）。
pub(crate) fn autofill_from_detection(cfg: &mut Config) {
    let detected = detect::detect_all(false);
    let npm_missing = cfg.npm_path.trim().is_empty() || !PathBuf::from(&cfg.npm_path).is_file();
    if npm_missing {
        if let Some(p) = detected.npm.as_ref() {
            cfg.npm_path = p.to_string_lossy().to_string();
        }
    }
    let dsh_missing = cfg.dsh_path.trim().is_empty() || !PathBuf::from(&cfg.dsh_path).is_file();
    if dsh_missing {
        if let Some(p) = detected.dsh.as_ref() {
            cfg.dsh_path = p.to_string_lossy().to_string();
        }
    }
}

pub fn config_dir(app: &AppHandle) -> PathBuf {
    app.path()
        .app_config_dir()
        .unwrap_or_else(|_| PathBuf::from(".dsh-desktop"))
}

pub fn config_path(app: &AppHandle) -> PathBuf {
    config_dir(app).join("config.json")
}

/// 旧版本（identifier 为 com.dsh.launcher）遗留的配置文件路径，仅用于一次性迁移
fn legacy_config_path() -> Option<PathBuf> {
    let base = std::env::var("APPDATA").ok()?;
    Some(PathBuf::from(base).join("com.dsh.launcher").join("config.json"))
}

pub fn load(app: &AppHandle) -> Config {
    let path = config_path(app);
    let mut first_run = false;
    let mut has_appearance = false;
    // 明文 last_url 迁移（MEDIUM-2）：≤1.2.5 把带 ?token= 的完整地址明文写在
    // `last_url` 键里。这里先把它取出来（只在还没有密文时），函数末尾再加密写回去，
    // 并把明文键删掉 —— 取出即加密，磁盘上不留明文副本。
    let mut legacy_last_url: Option<String> = None;
    let mut cfg = if let Ok(s) = std::fs::read_to_string(&path) {
        // 老版本 config.json 没有 appearance 字段：先探一下键是否存在（合法字符串值），
        // 缺失时下面再从 DSH 现有配置继承主题（cordis.patch.yml，回落旧版 settings.yaml），避免升级即把 DSH 页面改色。
        let raw = serde_json::from_str::<serde_json::Value>(&s).ok();
        has_appearance = raw
            .as_ref()
            .map(|v| v.get("appearance").and_then(|a| a.as_str()).is_some())
            .unwrap_or(false);
        // 只在「还没有密文」时才认这个明文键：非空即迁移，空串/非字符串当作没有
        let has_enc = raw
            .as_ref()
            .and_then(|v| v.get("last_url_enc"))
            .and_then(|v| v.as_str())
            .map(|h| !h.trim().is_empty())
            .unwrap_or(false);
        if !has_enc {
            legacy_last_url = raw
                .as_ref()
                .and_then(|v| v.get("last_url"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .filter(|u| !u.trim().is_empty());
        }
        serde_json::from_str::<Config>(&s).unwrap_or_default()
    } else {
        // 自动迁移旧目录 com.dsh.launcher → com.dsh.desktop，避免升级后配置丢失
        first_run = true;
        let mut migrated = None;
        if let Some(old) = legacy_config_path() {
            if old != path {
                if let Ok(s) = std::fs::read_to_string(&old) {
                    if let Ok(c) = serde_json::from_str::<Config>(&s) {
                        migrated = Some(c);
                    }
                }
            }
        }
        match migrated {
            // 迁移：旧配置必然没有 appearance 字段——先从 DSH 现有配置继承
            // 现有主题，再写盘，保证磁盘与内存一致（否则下次加载读到 system 会翻回去）
            Some(mut c) => {
                let prof = active_profile(&c.profile);
                if let Some(t) = read_dsh_theme(&c.dsh_home_dir, &prof) {
                    c.appearance = t;
                }
                let _ = save(app, &c);
                has_appearance = true;
                c
            }
            // 全新环境：不写盘（向导 finish_setup 负责落盘），继承逻辑走下方统一分支
            None => Config::default(),
        }
    };
    // 首次运行（config.json 尚未生成）时，向导「选择语言」一步的选择存在
    // ui-language sidecar 里；这里取它作为界面语言，等 finish_setup 真正
    // 写出 config.json 后就以其 language 字段为准（sidecar 随 save 一并清除）。
    if first_run {
        if let Some(lang) = read_ui_language_override(app) {
            cfg.language = lang;
        }
    }
    // 缺失/失效的路径用本机检测结果补齐（不写盘，写盘仍由用户「保存」触发）
    autofill_from_detection(&mut cfg);
    // 升级兼容：config.json 里没有 appearance 字段（老版本首次升级、或首次运行
    // 尚未走完向导）时，继承 DSH 现有主题（cordis.patch.yml，回落旧版 settings.yaml）；读不到则保持默认 system。
    // 这样升级桌面端不会把用户已经在 DSH 页面里选好的外观改掉。
    if !has_appearance {
        let prof = active_profile(&cfg.profile);
        if let Some(t) = read_dsh_theme(&cfg.dsh_home_dir, &prof) {
            cfg.appearance = t;
        }
    }
    // 明文 last_url 的迁移落到盘上：只动 `last_url` / `last_url_enc` 两个键，
    // **不整文件重写** —— 否则会把上面自动检测填好的路径顺手固化进用户配置
    //（autofill_from_detection 的约定是「只在内存生效，写盘仍由用户保存触发」）。
    // 加密失败时什么都不写：保留旧键让本次运行仍能复用地址，下次启动再试，
    // 绝不给明文换一个键名再存一遍。
    if let Some(url) = legacy_last_url {
        let _ = migrate_plaintext_last_url(app, &url);
    }
    cfg
}

// ---------- 原子写盘（安全审查 L-6） ----------
//
// 这些文件以前一律用 `fs::write` 直接覆盖，而它是「打开 + 截断 + 写入」三步：
// 崩溃 / 断电 / 被杀进程恰好发生在这中间时，磁盘上留下的是**半截**文件。
// 加载侧对 config.json 用的是 `serde_json::from_str(...).unwrap_or_default()`，
// 读到半截 JSON 就静默回落默认值 —— 用户一次崩溃就换来「所有设置被抹掉」
// （不构成提权，但属于会真实发生的数据丢失）；settings.yaml / cordis.patch.yml 那侧更麻烦，
// 因为我们只做「最小行编辑」，半截 YAML 会被 DSH 自己读进去。

/// 同一进程内保证每次调用用的临时文件名都不同（跨进程靠 pid 区分）。
static TMP_SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// 临时文件路径：与目标**同目录**（`rename` 的原子性要求），名字带 pid 与进程内序号。
fn tmp_path_for(path: &std::path::Path, pid: u32, seq: u32) -> PathBuf {
    let stem = path
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "config".to_string());
    path.with_file_name(format!("{}.tmp-{}-{}", stem, pid, seq))
}

/// 原子写盘：写同目录临时文件 → fsync → `rename` 覆盖目标。
///
/// 三个细节都是必要的：
/// - 临时文件必须与目标**同目录**：`rename` 只在同卷内是原子替换（`std::fs::rename`
///   跨卷时直接报错），放到 `%TEMP%` 就完全失去意义了；
/// - 用 `create_new` 而不是 `create`：目标名已存在时（可能是别人预置的符号链接）**失败**，
///   绝不顺着链接写到别处去；
/// - 先 `sync_all` 再 `rename`：否则崩溃后可能出现「目录项已指向新文件、内容还在缓存里」。
///
/// Windows 上 `std::fs::rename` 走 `MoveFileExW(MOVEFILE_REPLACE_EXISTING)`，
/// 对已存在的目标是覆盖式替换；POSIX `rename(2)` 语义相同。
///
/// 注意（留给 Linux 移植）：`rename` 会换掉 inode，目标原有的权限位不会自动继承，
/// 新文件拿到的是默认模式。当前调用点写的都不是敏感内容、且 Windows 下权限由目录 ACL
/// 决定，所以无影响；将来若在 Unix 上写需要 0600 的文件，要先 set_permissions 再 rename。
pub(crate) fn write_atomic(path: &std::path::Path, contents: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::Ordering;

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = tmp_path_for(path, std::process::id(), seq);

    // 连临时文件都建不起来时，目标文件一个字节都没动 —— 正是我们要的失败语义
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let mut failed = f.write_all(contents).err();
    if failed.is_none() {
        failed = f.sync_all().err();
    }
    drop(f);
    if let Some(e) = failed {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }

    // `rename` 可能被杀毒软件 / 备份/同步工具短暂占住目标文件而失败：它们打开文件时
    // 不带 FILE_SHARE_DELETE，而 MoveFileEx 需要目标文件的 DELETE 权限。这类占用通常
    // 只持续几毫秒，而「保存设置失败」是个用户很难自解释的错误 —— 所以做几次有界重试。
    // 重试仍失败就如实报错，**绝不退化成「直接覆盖写」**那条非原子路径。
    let mut attempts_left = 3u32;
    loop {
        match std::fs::rename(&tmp, path) {
            Ok(()) => return Ok(()),
            Err(e) => {
                attempts_left -= 1;
                if attempts_left == 0 {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(e);
                }
                std::thread::sleep(std::time::Duration::from_millis(15));
            }
        }
    }
}

/// 把 ≤1.2.5 留在 config.json 里的明文 `last_url` 迁移成 DPAPI 密文 `last_url_enc`
/// （读取-修改-写回，只动这两个键，其它字段原样保留）。
/// 返回 true = 盘上已处理完（明文键已消失）；false = 加密不可用或文件异常，什么都没动。
fn migrate_plaintext_last_url(app: &AppHandle, url: &str) -> bool {
    let Some(hex) = secret::seal(url) else { return false };
    let path = config_path(app);
    let Ok(s) = std::fs::read_to_string(&path) else { return false };
    let Ok(mut root) = serde_json::from_str::<serde_json::Value>(&s) else { return false };
    let Some(obj) = root.as_object_mut() else { return false };
    obj.insert("last_url_enc".to_string(), serde_json::Value::String(hex));
    obj.remove("last_url");
    let Ok(text) = serde_json::to_string_pretty(&root) else { return false };
    write_atomic(&path, text.as_bytes()).is_ok()
}

pub fn save(app: &AppHandle, cfg: &Config) -> Result<(), String> {
    let dir = config_dir(app);
    std::fs::create_dir_all(&dir).map_err(|e| {
        i18n::fmt("err_cfg_dir", &[&dir.display().to_string(), &e.to_string()])
    })?;
    let path = config_path(app);
    let s = serde_json::to_string_pretty(cfg).map_err(|e| e.to_string())?;
    // 原子替换（L-6）：写坏一次就等于把用户的全部设置抹成默认值
    write_atomic(&path, s.as_bytes()).map_err(|e| {
        i18n::fmt("err_cfg_write", &[&path.display().to_string(), &e.to_string()])
    })?;
    // config.json 一旦存在，语言以其中的 language 字段为准，sidecar 完成使命
    let _ = std::fs::remove_file(ui_language_sidecar_path(app));
    Ok(())
}

// ---------- 最近加载地址记忆（last_url_enc） ----------
//
// 这条记忆只记录「最近一次成功交给内嵌 WebView 的 DSH 完整地址」——它可能带
// `?token=<base64url>` 会话令牌，而该令牌能换取 30 天有效期的签名 cookie，
// 等于用户的 DSH 会话身份。所以（安全审查 MEDIUM-2）：
//
// - **明文绝不落盘**：写之前一律先 secret::seal()（Windows DPAPI，CurrentUser 作用域），
//   文件里只留十六进制密文；加密失败就干脆不记，绝不回落明文（代价只是这次不记地址）；
// - 它是**运行时记忆**、不是用户设置：不走设置页那套整体写盘。save_config 收到的是前端
//   按字段拼出来的 Config（不含本字段），所以那里显式沿用磁盘上的密文，见 process.rs；
// - 读取侧每次使用前在 process.rs::remembered_url_for 重新校验形状与端口；被手改、
//   损坏、换 Windows 用户解不开的记录一律当「没有」。它最多影响「连接现有服务 / 页面
//   重开」时加载哪个本机地址，那个 webview 没有任何 capability（remote origin + 无权限），
//   不存在提权面。
//
// 为什么不干脆删掉这条记忆：next 频道的裸地址会返回 401，没有它的话「连接现有服务」
// 与「页面重开」两个场景都要用户重新认证一次。

/// 更新 config.json 里的 `last_url_enc` 字段（读取-修改-写回，只动这一个键），失败静默。
/// 传空串 = 清除记录；密文写不进去时保持原值，**任何情况下都不会回落到明文**。
pub fn set_last_url(app: &AppHandle, url: &str) {
    let sealed = if url.trim().is_empty() {
        String::new()
    } else {
        match secret::seal(url) {
            Some(h) => h,
            // 加密不可用/失败：不写盘（保留原有记录），保持「没有明文落盘」这条不变量
            None => return,
        }
    };
    let path = config_path(app);
    let Ok(s) = std::fs::read_to_string(&path) else { return };
    let Ok(mut root) = serde_json::from_str::<serde_json::Value>(&s) else { return };
    // 磁盘上的 JSON 若被手改成非对象（数组/数字/字符串），直接放弃而不是 panic
    let Some(obj) = root.as_object_mut() else { return };
    obj.insert("last_url_enc".to_string(), serde_json::Value::String(sealed));
    // ≤1.2.5 留下的明文键：顺手删掉（只删这一个键，其它字段原样保留）
    obj.remove("last_url");
    if let Ok(text) = serde_json::to_string_pretty(&root) {
        let _ = write_atomic(&path, text.as_bytes());
    }
}

/// 读取最近一次记录的 DSH 页面地址（解开 `last_url_enc` 的密文）。
/// 缺失/空/解不开（换了 Windows 用户或机器、被手改）一律返回空串，形状校验在 process.rs。
///
/// 升级窗口：文件里可能还留着 ≤1.2.5 的明文 `last_url`（load() 启动时会把它加密成
/// `last_url_enc` 并整文件覆盖）。这里保留一条**只读**兼容分支，保证迁移落地前的同一次
/// 运行内行为不变；任何写路径（load 的迁移、set_last_url、save_config 保存）都会让那个
/// 明文键消失，所以它不会长期存在。
pub fn last_url(app: &AppHandle) -> String {
    let path = config_path(app);
    let Ok(s) = std::fs::read_to_string(&path) else { return String::new() };
    let Ok(root) = serde_json::from_str::<serde_json::Value>(&s) else { return String::new() };
    if let Some(hex) = root["last_url_enc"].as_str() {
        if !hex.trim().is_empty() {
            return secret::unseal(hex).unwrap_or_default();
        }
    }
    // 兼容分支：明文键只在迁移尚未落地时出现（见函数注释），同样是只读、用完即弃。
    root["last_url"].as_str().unwrap_or("").to_string()
}

// ---------- 「单键」写入（运行时记忆 / 单一偏好） ----------
//
// 为什么单独做这条路、而不是让前端 save_config 带上它们：
// 这些字段对应的是「一个动作只该改一个键」的操作（记住 Node 版本告警已确认、
// 用快捷键切换工具栏模式……）。走读取-修改-写回就不会顺手覆盖其它字段——
// save_config 是整体结构体写盘，前端一旦漏字段就可能把用户的确认/设置抹掉。

/// 只改 config.json 里的一个字符串键（读取-修改-写回）。
/// 写盘仍然走 L-6 的原子替换（`write_atomic`），**绝不回落**成直接覆盖。
///
/// 对 process.rs 可见（pub(crate)）：卸载 DSH 之后要把指向已删程序的 `dsh_path` 清空。
pub(crate) fn write_config_key(app: &AppHandle, key: &str, value: &str) -> Result<(), String> {
    let dir = config_dir(app);
    std::fs::create_dir_all(&dir)
        .map_err(|e| i18n::fmt("err_cfg_dir", &[&dir.display().to_string(), &e.to_string()]))?;
    let path = config_path(app);
    // 在「当前生效配置」上改这一个键：首次运行 config.json 还不存在时用默认配置，
    // 不会写出一个只有单个键的半成品文件。
    let mut root = serde_json::to_value(load(app)).unwrap_or_default();
    if !root.is_object() {
        root = serde_json::to_value(Config::default()).unwrap_or_default();
    }
    root[key] = serde_json::Value::String(value.trim().to_string());
    let text = serde_json::to_string_pretty(&root).map_err(|e| e.to_string())?;
    write_atomic(&path, text.as_bytes())
        .map_err(|e| i18n::fmt("err_cfg_write", &[&path.display().to_string(), &e.to_string()]))
}

/// 记下「用户已知 Node 低于 <min_version>，仍选择继续」；传空串 = 取消这个选择，
/// 恢复「版本过低就拦截启动」。取消这条路目前没有界面入口（首选项里那一行连同
/// 勾选框已移除，Node 的决定统一收在首次运行向导），保留它只是为了命令语义完整。
/// 写入的是**当时的下限**：以后程序把下限提高了，比对不相等就会重新告警。
pub fn remember_node_min_ack(app: &AppHandle, min_version: &str) -> Result<(), String> {
    write_config_key(app, "node_min_ack", min_version)
}

/// 读 config.json 里的一个字符串键是否「有值」。
///
/// 与 `write_config_key` 成对使用（Python 桥接的 pending 标记就是这么存的）：
/// **判「有值」而不是判「键存在」**，因为清除标记是写空串而不是删键 ——
/// 走同一个写入路径（原子替换、读改写合并）才不会漏掉别的设置。
pub(crate) fn read_config_flag(app: &AppHandle, key: &str) -> bool {
    let path = config_path(app);
    let Ok(s) = std::fs::read_to_string(&path) else {
        return false;
    };
    serde_json::from_str::<serde_json::Value>(&s)
        .ok()
        .and_then(|v| v.get(key).and_then(|x| x.as_str()).map(|t| !t.trim().is_empty()))
        .unwrap_or(false)
}

/// 记下工具栏模式偏好（调用方先用 `normalize_toolbar_mode` 归一化）。
/// 由快捷键 Ctrl+Shift+H 直接切换模式时调用：那条路径没有设置页表单可提交，
/// 只该动这一个键（首选项「保存」那条路仍走 save_config 整体提交）。
pub fn set_toolbar_mode(app: &AppHandle, mode: &str) -> Result<(), String> {
    write_config_key(app, "toolbar_mode", mode)
}

/// 记下「把 pnpm 的源对齐到 npm」**之前** pnpm 的源，供恢复按钮原路退回；
/// 传空串 = 清除（恢复成功后调用，让恢复按钮消失）。
///
/// 单键写入而不是整份 save_config：这是「一个动作只该改一个键」的典型
/// （对齐时写、恢复时清），走读取-修改-写回才不会顺手覆盖别的设置。
pub fn set_pnpm_registry_prev(app: &AppHandle, value: &str) -> Result<(), String> {
    write_config_key(app, "pnpm_registry_prev", value)
}

// ---------- 界面语言 sidecar（首次运行向导专用） ----------

/// sidecar 路径：<config 目录>\ui-language（内容只有 "zh" / "en" 一行）。
/// 仅在 config.json 尚不存在（first_run）期间生效：向导第一步选完语言立即
/// 持久化，中途中断重开也不会丢；finish_setup 写出 config.json 后即失效。
fn ui_language_sidecar_path(app: &AppHandle) -> PathBuf {
    config_dir(app).join("ui-language")
}

/// 记录向导里选择的语言（写入失败由调用方记录日志，不阻断界面切换）。
pub fn set_ui_language_override(app: &AppHandle, lang: &str) -> Result<(), String> {
    let dir = config_dir(app);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let value = if lang.eq_ignore_ascii_case("en") { "en" } else { "zh" };
    write_atomic(&ui_language_sidecar_path(app), value.as_bytes()).map_err(|e| e.to_string())
}

/// 读取 sidecar；内容非法（被手改）时忽略，回落默认 zh。
fn read_ui_language_override(app: &AppHandle) -> Option<String> {
    let raw = std::fs::read_to_string(ui_language_sidecar_path(app)).ok()?;
    let t = raw.trim();
    if t.eq_ignore_ascii_case("en") {
        Some("en".to_string())
    } else if t.eq_ignore_ascii_case("zh") {
        Some("zh".to_string())
    } else {
        None
    }
}

// ---------- 原子写盘的离线回归（安全审查 L-6） ----------

#[cfg(test)]
mod tests {
    use super::*;

    /// `active_profile` 是全程序唯一的 profile 事实来源：空 / 非法一律回落到 web。
    #[test]
    fn active_profile_falls_back_to_web_for_empty_or_unusable() {
        for raw in ["", "   ", "desktop", "Desktop", "a b", "a/b", "."] {
            assert_eq!(active_profile(raw), "web", "{raw:?} 应回落到 web");
        }
    }

    /// 合法名原样返回，且**不做大小写归一**：ByDev 在 Windows 上确实能启动，
    /// 把它改写成 bydev 会让日志与目录路径对不上用户手写的那份配置。
    #[test]
    fn active_profile_keeps_valid_names_verbatim() {
        assert_eq!(active_profile("dev"), "dev");
        assert_eq!(active_profile("web"), "web");
        assert_eq!(active_profile("ByDev"), "ByDev");
        // 两侧空白要修掉，但不能因此丢掉名字
        assert_eq!(active_profile("  dev  "), "dev");
    }

    /// serde 的容器级 `#[serde(default)]` 用的是 **`Config::default()`**，不是字段类型的
    /// `Default` —— 所以 config.json 缺 `profile` 键时，反序列化得到的是 `"web"` 而**不是**
    /// 空串。这条钉住那个真机教训：`save_config` 里"缺字段才沿用磁盘值"的守卫因此永远
    /// 不触发，前端（显式白名单，压根不发 `profile`）每保存一次就把手改的 profile 抹回 web。
    #[test]
    fn missing_profile_key_deserializes_to_web_not_empty() {
        let json = r#"{"port":3080}"#;
        let c: Config = serde_json::from_str(json).expect("deserialize");
        assert_eq!(
            c.profile, "web",
            "容器级 serde(default) 会填 Config::default() 的值，不是空串"
        );
        assert!(!c.profile.trim().is_empty(), "非空 → 基于空串的守卫永远不会触发");
    }

    /// profile 目录只由「家目录 + profile 名」决定，不读 DSH_PROFILE_DIR，
    /// 也不看目录里谁存在 —— 那两种做法都会制造第二套事实来源。
    #[test]
    fn profile_dir_is_home_profiles_name() {        let got = dsh_profile_dir(r"D:\DSH\Home", "devdemo");
        assert_eq!(got, PathBuf::from(r"D:\DSH\Home").join("profiles").join("devdemo"));
    }

    /// 切换 profile 之后，语言/主题只能写进**那个** profile，绝不能碰到 web。
    ///
    /// 这是 P1 最容易写错、后果最隐蔽的一处：写错目录时界面一切正常，用户却在
    /// 新 profile 里看不到任何偏好变化。用两个真实目录把它钉住。
    #[test]
    fn preference_write_lands_in_the_active_profile_only() {
        let _g = lock();
        let home = scratch_dir("profile-scope");
        let profiles = home.join("profiles");
        let web = profiles.join("web");
        let dev = profiles.join("devdemo");
        std::fs::create_dir_all(&web).unwrap();
        std::fs::create_dir_all(&dev).unwrap();
        // web 里预置一份内容，稍后核对它一个字节都没变
        let web_patch = web.join("cordis.patch.yml");
        let web_before = "- id: locale\n  config:\n    preference: zh\n";
        std::fs::write(&web_patch, web_before).unwrap();

        let home_str = home.to_string_lossy().to_string();
        sync_dsh_locale(&home_str, "devdemo", "en").expect("写 devdemo");

        assert_eq!(
            read_patch_preference(&dev, "locale").as_deref(),
            Some("en"),
            "locale 必须写进 devdemo"
        );
        assert_eq!(
            std::fs::read_to_string(&web_patch).unwrap(),
            web_before,
            "web 的 cordis.patch.yml 不该被改动"
        );
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn python_bridge_pending_survives_load_save_roundtrip() {
        // 真机教训（2026-10-11）：这个字段曾是 config.json 里的「孤儿键」——
        // 结构体没有它，任何 load → 写回都把它丢弃，pending 标记装完即被抹。
        // 这条测试守住：字段存在，且序列化/反序列化往返后原样保留。
        let mut c = Config::default();
        assert!(c.python_bridge_pending.is_empty());
        c.python_bridge_pending = r"D:\Programs\Python\python.exe".to_string();
        let text = serde_json::to_string(&c).expect("serialize Config");
        let back: Config = serde_json::from_str(&text).expect("deserialize Config");
        assert_eq!(
            back.python_bridge_pending,
            r"D:\Programs\Python\python.exe",
            "pending 标记必须在整体写盘往返中存活"
        );
    }

    #[test]
    fn office_fields_survive_roundtrip_and_default_sensibly() {
        // 与 python_bridge_pending 同一条教训：office_* 五个字段都必须是正式字段，
        // 任何一次 load → 写回（前端保存首选项、set_last_url 单键写…）不能丢它们。
        let mut c = Config::default();
        assert_eq!(c.office_docserver_port, 8080);
        assert_eq!(c.office_doc_port, 3310);
        assert!(c.office_docserver_url.is_empty());
        assert!(c.office_install_dir.is_empty());
        assert!(c.office_bridge_pending.is_empty());
        c.office_docserver_port = 8090;
        c.office_doc_port = 3311;
        c.office_docserver_url = "http://127.0.0.1:8090".to_string();
        c.office_install_dir = r"D:\Programs\ONLYOFFICE\DocumentServer".to_string();
        c.office_bridge_pending = "docserver:8090".to_string();
        let text = serde_json::to_string(&c).expect("serialize Config");
        let back: Config = serde_json::from_str(&text).expect("deserialize Config");
        assert_eq!(back.office_docserver_port, 8090);
        assert_eq!(back.office_doc_port, 3311);
        assert_eq!(back.office_docserver_url, "http://127.0.0.1:8090");
        assert_eq!(back.office_install_dir, r"D:\Programs\ONLYOFFICE\DocumentServer");
        assert_eq!(back.office_bridge_pending, "docserver:8090");
    }

    #[test]
    fn office_config_without_fields_falls_back_to_defaults() {
        // 旧版 config.json 没有 office_* 键：serde(default) 必须兜住，
        // 不能让整份配置反序列化失败（那会连用户其它设置一起打回默认值）。
        let legacy = r#"{"port": 3080, "language": "zh"}"#;
        let c: Config = serde_json::from_str(legacy).expect("legacy config must parse");
        assert_eq!(c.office_docserver_port, 8080);
        assert_eq!(c.office_doc_port, 3310);
        assert!(c.office_bridge_pending.is_empty());
    }

    /// 验收第 9 条（三根柱子之一）：`mst_pending` 必须是 Config 正式字段。
    /// 真机教训（2026-10-11，python_bridge_pending）：这个键当初只走单键写入、
    /// 结构体里没有对应字段，于是任何一次「load → 整体写回」都把它当未知键丢弃 ——
    /// 装完即被抹，激活链永远不跑，而且一行日志都没有。
    #[test]
    fn mst_pending_survives_serialize_roundtrip() {
        let mut c = Config::default();
        assert!(c.mst_pending.is_empty(), "默认值必须是「没有 pending」");
        // 部分失败的形状：列表里只剩没装上的那一个
        c.mst_pending = "dsh-memory2skill".to_string();
        let text = serde_json::to_string(&c).expect("serialize Config");
        let back: Config = serde_json::from_str(&text).expect("deserialize Config");
        assert_eq!(back.mst_pending, "dsh-memory2skill", "pending 必须在整体写盘往返中存活");
        // 两个都没装上的形状
        c.mst_pending = "dsh-tool-search,dsh-memory2skill".to_string();
        let back2: Config =
            serde_json::from_str(&serde_json::to_string(&c).unwrap()).expect("roundtrip 2");
        assert_eq!(back2.mst_pending, "dsh-tool-search,dsh-memory2skill");
    }

    #[test]
    fn legacy_config_without_mst_pending_falls_back_to_empty() {
        // 老版本 config.json 没有 mst_pending 键：serde(default) 必须兜住，
        // 且回落值是「没有 pending」而不是某个脏包名。
        // mst_registered_at 同一次加的键：缺失必须回落 0（= 文案按已生效兼容处理）。
        let legacy = r#"{"port": 3080, "language": "zh"}"#;
        let c: Config = serde_json::from_str(legacy).expect("legacy config must parse");
        assert!(c.mst_pending.is_empty());
        assert_eq!(c.mst_registered_at, "");
    }

    /// 改名前存下的老配置（kb_pending / kb_registered_at）不能被当成未知键丢掉。
    /// 块从「知识库」改名成「记忆，技能与工具」时这两个键跟着改名，serde alias
    /// 就靠这条钉住：老用户的待注册标记与被注册时刻在升级后仍生效，不重装也补注册。
    #[test]
    fn legacy_kb_keys_are_aliased_to_mst_fields() {
        let old = r#"{"port": 3080, "kb_pending": "dsh-memory2skill", "kb_registered_at": "1700000000000"}"#;
        let c: Config = serde_json::from_str(old).expect("old kb keys must still parse");
        assert_eq!(c.mst_pending, "dsh-memory2skill");
        assert_eq!(c.mst_registered_at, "1700000000000");
        // 序列化只写新名（旧键不再出现），一次写盘就完成改名。
        let text = serde_json::to_string(&c).unwrap();
        assert!(text.contains("\"mst_pending\""));
        assert!(!text.contains("kb_pending"));
    }

    // 依赖 Windows 路径语义（盘符 / 反斜杠 / Program Files 环境变量）：
    // 非 Windows 平台上 path_shape 会把 `C:\...` 判成相对路径，第一条断言必挂，
    // 所以与文件里其它路径类测试一样加 #[cfg(windows)]
    #[cfg(windows)]
    #[test]
    fn validate_office_install_dir_rules() {
        // 空串 = 用官方默认，不是错误
        assert!(validate_office_install_dir("").unwrap().is_none());
        assert!(validate_office_install_dir("   ").unwrap().is_none());
        // Program Files 子目录放行（官方默认就在那里；与 Python 那条刻意相反）
        assert!(validate_office_install_dir(r"C:\Program Files\ONLYOFFICE\DocumentServer").is_ok());
        // 系统目录拒绝
        assert!(validate_office_install_dir(r"C:\Windows\OnlyOffice").is_err());
        assert!(validate_office_install_dir(r"C:\ProgramData\OnlyOffice").is_err());
        // Program Files 根目录本身拒绝（common 已挡，这里确认没被 office 层放掉）
        assert!(validate_office_install_dir(r"C:\Program Files").is_err());
        // 盘符根拒绝
        assert!(validate_office_install_dir(r"D:\\").is_err());
        // 相对路径 / UNC 拒绝（path_shape）
        assert!(validate_office_install_dir("relative\\path").is_err());
        assert!(validate_office_install_dir(r"\\server\share\onlyoffice").is_err());
        // 非 office 层的新增：长度上限与其它安装一致（200）
        let long = format!("C:\\{}", "a".repeat(300));
        assert!(validate_office_install_dir(&long).is_err());
    }
    use std::path::{Path, PathBuf};
    use std::sync::atomic::Ordering;

    /// 下面有两个用例要「预测 `TMP_SEQ` 的下一个值」来制造临时名碰撞，而
    /// `cargo test` 默认多线程跑同一个二进制里的用例 —— 并行会让预测失效。
    /// 用一个全局锁把它们串起来（锁被 panic 毒化时直接复用内部值，不让它再传染）。
    static TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn lock() -> std::sync::MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn bytes(s: &str) -> Vec<u8> {
        s.as_bytes().to_vec()
    }

    /// 独占创建一个测试用临时目录。**不用 `create_dir_all`**：名字撞上就直接失败，
    /// 不顺着已有目录往下写（与 `write_atomic` 用 `create_new` 是同一个思路）。
    fn scratch_dir(tag: &str) -> PathBuf {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "dsh-config-test-{}-{}-{}",
            tag,
            std::process::id(),
            seq
        ));
        std::fs::create_dir(&dir).expect("创建测试临时目录失败");
        dir
    }

    #[test]
    fn tmp_path_for_stays_in_target_dir() {
        let _g = lock();
        let target = Path::new(r"C:\Users\me\AppData\Roaming\com.dsh.desktop\config.json");
        let tmp = tmp_path_for(target, 4321, 7);

        // 必须与目标**同目录**：`rename` 只在同卷内原子替换，丢到 %TEMP% 就白做了
        assert_eq!(tmp.parent(), target.parent());
        assert_eq!(
            tmp.file_name().unwrap().to_string_lossy().as_ref(),
            "config.json.tmp-4321-7"
        );
        // 临时名 ≠ 目标名 —— 否则「先写临时文件」就退化成「直接覆盖目标」了
        assert_ne!(tmp, target.to_path_buf());
    }

    #[test]
    fn write_atomic_creates_and_truncates() {
        let _g = lock();
        let dir = scratch_dir("replace");
        let target = dir.join("config.json");

        write_atomic(&target, &bytes(r#"{"port":3080}"#)).expect("首次写入");
        assert_eq!(std::fs::read(&target).unwrap(), bytes(r#"{"port":3080}"#));

        // 关键：第二次内容**更短**，必须把旧内容截断干净。
        // `fs::write` 也能截断，但它是「打开 + 截断 + 写入」三步，崩在中间就是半截
        // JSON（加载侧 `unwrap_or_default()` 会静默回落默认值 = 设置被抹掉）。
        // 这里用「内容恰好相等」顺带挡住「追加写」这类退步。
        write_atomic(&target, &bytes("{}")).expect("覆盖写入");
        assert_eq!(std::fs::read(&target).unwrap(), bytes("{}"));

        // 目录里只该剩下目标文件：临时文件必须已经被 rename 走（失败时则被清理掉）
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        assert_eq!(names, vec!["config.json".to_string()]);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_atomic_refuses_preexisting_temp_name() {
        let _g = lock();
        let dir = scratch_dir("create_new");
        let target = dir.join("settings.yaml");

        // 预置一个「与即将使用的临时名完全相同」的文件：`write_atomic` 必须以
        // `create_new` 失败收场，而不是顺着这个已存在的文件（可能是别人放的符号链接）
        // 把内容写到别处去。
        let seq = TMP_SEQ.load(Ordering::Relaxed);
        let colliding = tmp_path_for(&target, std::process::id(), seq);
        std::fs::write(&colliding, b"attacker").unwrap();

        assert!(
            write_atomic(&target, &bytes("port: 3080\n")).is_err(),
            "临时名已存在时必须失败"
        );
        // 预置文件一个字节都没被动过，目标文件也不该被建出来
        assert_eq!(std::fs::read(&colliding).unwrap(), bytes("attacker"));
        assert!(!target.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------- 工具栏模式（pinned / auto） ----------

    /// 归一化：非法值 / 空值一律回落 pinned（历史行为），只认 auto 一族的写法。
    #[test]
    fn toolbar_mode_normalization() {
        assert_eq!(normalize_toolbar_mode("auto"), "auto");
        assert_eq!(normalize_toolbar_mode("  AUTO  "), "auto");
        assert_eq!(normalize_toolbar_mode("auto-hide"), "auto");
        assert_eq!(normalize_toolbar_mode("auto_hide"), "auto");
        assert_eq!(normalize_toolbar_mode("pinned"), "pinned");
        assert_eq!(normalize_toolbar_mode(""), "pinned");
        assert_eq!(normalize_toolbar_mode("floating"), "pinned");
        assert_eq!(Config::default().toolbar_mode, "pinned");
    }

    /// 老配置（没有 toolbar_mode 字段）必须反序列化成 pinned：这是「升级不改变行为」的
    /// 硬要求 —— 哪天有人把默认值改成 auto，所有人的工具栏都会在升级后突然消失。
    #[test]
    fn legacy_config_without_toolbar_mode_falls_back_to_pinned() {
        let legacy: Config =
            serde_json::from_str(r#"{"port":3080,"language":"zh"}"#).expect("老配置应能解析");
        assert_eq!(legacy.toolbar_mode, "pinned");
        assert_eq!(legacy.port, 3080);
        // 显式写了 auto 时照常生效（键名拼错 / 换写法由 normalize_toolbar_mode 兜底）
        let current: Config =
            serde_json::from_str(r#"{"toolbar_mode":"auto"}"#).expect("新配置应能解析");
        assert_eq!(current.toolbar_mode, "auto");
    }

    // ---------- cordis.patch.yml（DSH 0.2.x 的 profile 偏好层） ----------

    /// 条目存在且有 preference：只替换那一行（保留原缩进）；同块兄弟键、其它
    /// 条目、文件头注释逐字保留 —— 这是 DSH 自己在维护的文件。
    #[test]
    fn patch_entry_replaces_preference_and_preserves_the_rest() {
        let src = "# 顶部注释\n- id: ui-settings-general\n  config:\n    welcomeNoticeVersion: 1\n- id: ui-theme\n  name: \"@deepseek-ai/dsh-client-ui-theme\"\n  config:\n    preference: light\n    fontSize: 14\n- id: locale\n  name: \"@deepseek-ai/dsh-client-locale\"\n  config:\n    preference: zh\n- id: github\n  disabled: false\n";
        let out = upsert_patch_entry(src, "locale", "@deepseek-ai/dsh-client-locale", "en");
        assert!(
            out.contains("    preference: en\n"),
            "locale 的 preference 应被替换：\n{out}"
        );
        assert!(!out.contains("preference: zh"), "旧值必须消失：\n{out}");
        assert!(
            out.contains("    preference: light\n    fontSize: 14\n"),
            "ui-theme 条目不得被波及：\n{out}"
        );
        assert!(out.starts_with("# 顶部注释\n"), "文件头注释必须逐字保留");
        assert!(
            out.ends_with("- id: github\n  disabled: false\n"),
            "后续条目必须逐字保留：\n{out}"
        );
        assert_eq!(out.matches("- id: locale").count(), 1, "不得追加重复条目");
    }

    /// config: 块存在但没有 preference：插在块首（缩进取块内首个非空行）。
    #[test]
    fn patch_entry_inserts_preference_into_existing_config_block() {
        let src = "- id: locale\n  name: \"@deepseek-ai/dsh-client-locale\"\n  config:\n    fontSize: 14\n";
        let out = upsert_patch_entry(src, "locale", "x", "zh");
        assert!(
            out.contains("  config:\n    preference: zh\n    fontSize: 14\n"),
            "应插在 config: 块首、fontSize 之前：\n{out}"
        );
    }

    /// 条目存在但没有 config: 块：整块补在条目末尾（下一条目之前）。
    #[test]
    fn patch_entry_inserts_config_block_when_entry_lacks_it() {
        let src = "- id: locale\n  name: \"@deepseek-ai/dsh-client-locale\"\n- id: github\n  disabled: false\n";
        let out = upsert_patch_entry(src, "locale", "@deepseek-ai/dsh-client-locale", "zh");
        assert!(
            out.contains("- id: locale\n  name: \"@deepseek-ai/dsh-client-locale\"\n  config:\n    preference: zh\n"),
            "config 块应补在条目键层：\n{out}"
        );
        assert!(
            out.contains("\n- id: github\n  disabled: false\n"),
            "github 条目必须原样保留：\n{out}"
        );
    }

    /// 条目不存在：空一行后追加到文件末尾，已有内容原样保留。
    #[test]
    fn patch_entry_appends_when_missing() {
        let src = "- id: ui-theme\n  config:\n    preference: light\n";
        let out = upsert_patch_entry(src, "locale", "@deepseek-ai/dsh-client-locale", "zh");
        assert!(
            out.ends_with("\n- id: locale\n  name: \"@deepseek-ai/dsh-client-locale\"\n  config:\n    preference: zh\n"),
            "新条目应空一行后追加到末尾：\n{out}"
        );
        assert!(out.starts_with("- id: ui-theme\n"), "已有内容不得被动过");
    }

    /// 全新文件：说明头 + 仅含该条目。
    #[test]
    fn patch_entry_creates_new_file_shape() {
        let out = upsert_patch_entry("", "locale", "@deepseek-ai/dsh-client-locale", "zh");
        assert!(
            out.starts_with("# 由 DSH Desktop 写入"),
            "全新文件要有一行说明头：\n{out}"
        );
        assert!(
            out.contains("- id: locale\n  name: \"@deepseek-ai/dsh-client-locale\"\n  config:\n    preference: zh\n")
        );
    }

    /// 首行带 BOM 不得让定位失败 —— 否则会追加出重复条目（重复 id 在 YAML 层是
    /// 未定义行为，DSH 侧可能拒收整份补丁）。
    #[test]
    fn patch_entry_matches_first_line_with_bom() {
        let src = "\u{feff}- id: locale\n  config:\n    preference: zh\n";
        let out = upsert_patch_entry(src, "locale", "x", "en");
        assert!(out.contains("preference: en"));
        assert_eq!(
            out.matches("- id: locale").count(),
            1,
            "BOM 不得让匹配失败、追加出重复条目：\n{out}"
        );
    }

    /// 嵌套的缩进 `- id:` 列表不是条目边界 —— 真实文件里 providers 的 models
    /// 全是这种形状，定位必须只认列 0 的数组项。
    #[test]
    fn patch_entry_nested_list_items_are_not_entry_boundaries() {
        let src = "- id: llm-pi-ai\n  config:\n    providers:\n      qwen:\n        models:\n          - id: a\n          - id: b\n- id: locale\n  config:\n    preference: zh\n";
        let out = upsert_patch_entry(src, "locale", "x", "en");
        assert!(
            out.contains("          - id: b\n- id: locale\n  config:\n    preference: en\n"),
            "嵌套列表必须逐字保留且条目边界不被误判：\n{out}"
        );
    }

    /// 读取路径：从真实文件形状里读出各条目的 preference，缺失条目返回 None。
    #[test]
    fn patch_preference_read_roundtrip() {
        let _g = lock();
        let dir = scratch_dir("patch-read");
        std::fs::write(
            dir.join("cordis.patch.yml"),
            bytes("- id: ui-theme\n  config:\n    preference: light\n    fontSize: 14\n- id: locale\n  config:\n    preference: zh\n"),
        )
        .unwrap();
        assert_eq!(
            read_patch_preference(&dir, "ui-theme").as_deref(),
            Some("light")
        );
        assert_eq!(read_patch_preference(&dir, "locale").as_deref(), Some("zh"));
        assert_eq!(read_patch_preference(&dir, "missing"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 写入路径：目录与文件都不存在时创建；二次写入走「替换」而非追加。
    #[test]
    fn sync_patch_preference_creates_then_rewrites() {
        let _g = lock();
        let dir = scratch_dir("patch-write");
        sync_patch_preference(&dir, "locale", "@deepseek-ai/dsh-client-locale", "en")
            .expect("首写");
        assert_eq!(
            read_patch_preference(&dir, "locale").as_deref(),
            Some("en")
        );
        sync_patch_preference(&dir, "locale", "@deepseek-ai/dsh-client-locale", "zh")
            .expect("覆写");
        let text = std::fs::read_to_string(dir.join("cordis.patch.yml")).unwrap();
        assert!(
            text.contains("preference: zh") && !text.contains("preference: en"),
            "覆写后不得残留旧值：\n{text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// DSH 建**空** patch 层时写的是一行 `[]`。在它后面追加条目会得到
    /// `[]` + `- id: …`，顶层不再是合法 YAML 数组，DSH 直接拒收整个文件：
    ///   Error: failed to parse overlay …/cordis.patch.yml:
    ///          YAMLException: end of the stream or a document separator is expected
    /// （真机实证 2026-12-11：P4 新建的 profile 因为这个起不来。）
    /// 所以追加时必须先剥掉那个占位行。
    #[test]
    fn empty_array_placeholder_is_removed_before_appending() {
        let src = "# Your patch layer for this dsh profile, applied after every bundle layer:\n# a top-level YAML array of loader patch entries (id-targeted config\n# overrides, disables, and insert lists; `!!js` expressions allowed).\n[]\n";
        let out = upsert_patch_entry(src, "locale", "@deepseek-ai/dsh-client-locale", "zh");
        assert!(
            !out.lines().any(|l| l.trim() == "[]"),
            "占位的 [] 必须被去掉，否则 YAML 解析失败：\n{out}"
        );
        assert!(out.contains("- id: locale"), "条目必须写进去：\n{out}");
        assert!(out.contains("preference: zh"), "preference 必须写对：\n{out}");
        // 顶层必须只剩一个数组：注释行之后第一个非空行就是数组项
        let first_item = out
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty() && !l.starts_with('#'))
            .unwrap_or("");
        assert!(
            first_item.starts_with("- id:"),
            "第一个非注释非空行必须是数组项，实际: {first_item}\n{out}"
        );
    }

    /// 同上，但文件里**已有真实条目**时不能误伤（`[]` 只在它单独出现时才剥）。
    #[test]
    fn existing_entries_are_not_disturbed_by_the_placeholder_fix() {
        let src = "# head\n- id: ui-theme\n  config:\n    preference: light\n";
        let out = upsert_patch_entry(src, "locale", "@deepseek-ai/dsh-client-locale", "zh");
        assert!(out.contains("- id: ui-theme"), "既有条目必须保留：\n{out}");
        assert!(out.contains("preference: light"), "既有 preference 不能被改：\n{out}");
        assert!(out.contains("- id: locale"), "新条目必须追加：\n{out}");
    }

    // ---------- 引导安装 Node.js 的自定义安装目录 ----------

    /// 空 = 用官方默认目录。这是「老用户升级后行为完全不变」的那条路径：
    /// 必须是 Ok(None)，不能报错 —— 一报错，所有没碰过这个输入框的人都会被向导拦住。
    #[test]
    fn node_install_dir_empty_means_default() {
        assert_eq!(validate_node_install_dir("").unwrap(), None);
        assert_eq!(validate_node_install_dir("   ").unwrap(), None);
        assert_eq!(validate_node_install_dir("\t").unwrap(), None);
    }

    /// 形状类错误复用 err_path_* 那套既有判断（绝对路径 / 非 UNC / 无 `..` / 非驱动器根）。
    /// 这些值都会被送进一个**提权**的安装程序，所以这里守的是「它们确实接上了」，
    /// 而不是「随便什么串都能过」。每个用例在 Windows 与 Linux 上都是 Err，断言不挑平台。
    #[test]
    fn node_install_dir_rejects_bad_shapes() {
        for bad in [
            r"nodejs",               // 相对路径
            r"\\server\share\node",  // UNC：node.exe 会变成网络对端提供的东西
            r"C:\nodejs\..\windows", // `..` 不允许被折叠洗白
            r"C:\",                  // 驱动器根
            r"D:",                   // 同上（连分隔符都没有）
        ] {
            assert!(
                validate_node_install_dir(bad).is_err(),
                "应当拒绝这个路径: {bad}"
            );
        }
    }

    /// `"` 会破坏 msiexec 自己的属性解析（`INSTALLDIR=D:\a"b` 的引号会被当成值边界）；
    /// `:` 只允许出现在盘符那一位，此后任何 `:` 都是非法写法。
    #[test]
    fn node_install_dir_rejects_illegal_chars() {
        for bad in [r#"D:\a"b"#, r"D:\a|b", r"D:\a?b", r"D:\a*b", r"C:\a:b"] {
            assert!(
                validate_node_install_dir(bad).is_err(),
                "应当拒绝这个路径: {bad}"
            );
        }
    }

    /// 长度上限：node.exe / npm / node_modules 会在这个目录之下再建几层，
    /// 逼近 MAX_PATH 之后 MSI 会在装到一半时以看不出根因的方式失败。
    #[test]
    fn node_install_dir_rejects_overlong_path() {
        let long = format!(r"C:\{}", "a".repeat(NODE_INSTALL_DIR_MAX_CHARS));
        assert!(validate_node_install_dir(&long).is_err());
    }

    /// 目标已存在但不是文件夹：提前说清楚，别让 MSI 在写第一个文件时失败。
    #[test]
    fn node_install_dir_rejects_existing_file() {
        let dir = scratch_dir("node-install-file");
        let file = dir.join("nodejs");
        std::fs::write(&file, b"x").unwrap();
        assert!(validate_node_install_dir(&file.to_string_lossy()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 反向回归：`Program Files` 在这里是**官方默认位置**（不同于家目录里它是禁区），
    /// 子目录必须放行；但「恰好装到 Program Files 根目录」要把 node.exe 撒进程序目录，
    /// 必须拒绝。哪天有人顺手把 system_roots() 整套抄过来，这条会立刻失败。
    #[cfg(windows)]
    #[test]
    fn node_install_dir_allows_program_files_subdir_but_not_its_root() {
        let pf = env_lower("ProgramFiles").expect("Windows 上应当有 ProgramFiles");
        let sub = format!(r"{}\nodejs-probe-{}", pf, std::process::id());
        assert!(
            validate_node_install_dir(&sub).is_ok(),
            "官方默认位置（Program Files\\nodejs）必须合法"
        );
        assert!(
            validate_node_install_dir(&pf).is_err(),
            "Program Files 根目录本身不能作为安装目录"
        );
    }

    /// 系统目录连同其子目录一律不行 —— 这是这个校验存在的**主要安全理由**。
    #[cfg(windows)]
    #[test]
    fn node_install_dir_rejects_system_dirs() {
        let sysroot = env_lower("SystemRoot").expect("Windows 上应当有 SystemRoot");
        assert!(validate_node_install_dir(&format!(r"{}\System32", sysroot)).is_err());
        if let Some(pd) = env_lower("ProgramData") {
            assert!(validate_node_install_dir(&format!(r"{}\nodejs", pd)).is_err());
        }
    }

    /// 盘符不存在要提前拦住，否则 MSI 报的是一个和路径无关的错误码（1606/1601），
    /// 用户根本看不出是自己填错了盘符。找一个本机确实不存在的盘符来测。
    #[cfg(windows)]
    #[test]
    fn node_install_dir_requires_existing_drive() {
        let missing = ('C'..='Z').find(|c| !Path::new(&format!("{}:\\", c)).exists());
        match missing {
            Some(c) => assert!(
                validate_node_install_dir(&format!(r"{}:\nodejs", c)).is_err(),
                "盘符 {c}: 不存在，应当拒绝"
            ),
            // 极端情况：C~Z 全都挂着。此时这条断言无从构造，跳过比误报好。
            None => {}
        }
    }

    /// 正常路径：放在本机真实存在的目录上必须通过，并返回**规范化**结果
    /// （统一分隔符、去掉结尾的 `\`），调用方要用返回值而不是原始输入串。
    #[test]
    fn node_install_dir_accepts_real_dir_and_normalizes() {
        let dir = scratch_dir("node-install-ok");
        let raw = format!(r"{}\", dir.display());
        let norm = validate_node_install_dir(&raw)
            .expect("真实存在的目录应当通过")
            .expect("非空输入应当返回 Some");
        assert!(!norm.ends_with('\\'), "结尾分隔符应当被去掉: {norm}");
        assert_eq!(norm, dir.to_string_lossy().trim_end_matches('\\'));
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---------- DSH 的安装位置（npm 全局目录 / --prefix） ----------
    //
    // 规则与 Node 的安装目录共用同一个内核，所以这里只钉两件**它独有**的事：
    // ① 空串 = 不传 --prefix（沿用今天的行为）；② 经 cmd.exe 送出去的字符串
    // 不能带 % ! "（这条是 Node 那条没有的）。

    #[test]
    fn npm_prefix_empty_means_no_prefix_flag() {
        assert_eq!(validate_npm_prefix("").unwrap(), None);
        assert_eq!(validate_npm_prefix("   ").unwrap(), None);
        assert_eq!(validate_npm_prefix("\t").unwrap(), None);
    }

    /// 共用内核确实接上了：形状类错误一个都不能漏。
    #[test]
    fn npm_prefix_rejects_bad_shapes() {
        for bad in [
            r"npm-global",
            r"\\server\share\dsh",
            r"C:\dsh\..\windows",
            r"C:\",
            r"D:",
        ] {
            assert!(
                validate_npm_prefix(bad).is_err(),
                "应当拒绝这个路径: {bad}"
            );
        }
    }

    /// 这条是 validate_npm_prefix 独有的一刀：值会被 quote_token() 成对加引号后
    /// **经 cmd.exe** 交给 npm.cmd，而 cmd 在双引号内仍会展开 `%VAR%`、延迟展开下
    /// `!` 另有含义、`"` 会破坏引号配对 —— 只能拒绝，不能转义。
    /// 反向半边同样重要：`&` 在双引号内是字面量（见 validate_program_path 的注释），
    /// 所以带 `&` 的目录名必须放行，别把规则收得比真正需要更紧。
    #[test]
    fn npm_prefix_rejects_cmd_metacharacters_but_allows_ampersand() {
        for bad in [r"D:\a%b", r"D:\a!b", r#"D:\a"b"#] {
            assert!(
                validate_npm_prefix(bad).is_err(),
                "应当拒绝这个路径: {bad}"
            );
        }
        let dir = scratch_dir("npm-prefix-amp");
        let with_amp = dir.join("a & b");
        std::fs::create_dir_all(&with_amp).unwrap();
        assert!(
            validate_npm_prefix(&with_amp.to_string_lossy()).is_ok(),
            "双引号内的 & 是字面量，带 & 的目录名应当放行"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 这个值现在还会**写进 `~/.npmrc`**（`prefix=` 一行），所以 ini 的注释起点
    /// `#` / `;` 也必须当场拒掉：写进去会被 npm 静默截断成另一个目录，
    /// 于是「装到 A、卸载去 B」—— 正是本次要修的 bug 的另一种复发方式。
    #[test]
    fn npm_prefix_rejects_npmrc_comment_characters() {
        for bad in [r"D:\a#b", r"D:\a;b"] {
            assert!(
                validate_npm_prefix(bad).is_err(),
                "应当拒绝这个路径: {bad}"
            );
        }
    }

    /// 正常路径：真实存在的目录必须通过，并返回规范化结果。
    #[test]
    fn npm_prefix_accepts_real_dir_and_normalizes() {
        let dir = scratch_dir("npm-prefix-ok");
        let raw = format!(r"{}\", dir.display());
        let norm = validate_npm_prefix(&raw)
            .expect("真实存在的目录应当通过")
            .expect("非空输入应当返回 Some");
        assert!(!norm.ends_with('\\'), "结尾分隔符应当被去掉: {norm}");
        assert_eq!(norm, dir.to_string_lossy().trim_end_matches('\\'));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 与 Node 那条同一期望：`Program Files` 子目录合法、根目录本身不合法。
    /// 这条同时证明共用内核的错误键换成了 npm 那一套（而不是 Node 的）。
    #[cfg(windows)]
    #[test]
    fn npm_prefix_allows_program_files_subdir_but_not_its_root() {
        let pf = env_lower("ProgramFiles").expect("Windows 上应当有 ProgramFiles");
        let sub = format!(r"{}\dsh-global-probe-{}", pf, std::process::id());
        assert!(validate_npm_prefix(&sub).is_ok());
        assert!(validate_npm_prefix(&pf).is_err());
    }

    // ---------- npm 缓存位置（首选项）与 ~/.npmrc 的最小行编辑 ----------

    #[test]
    fn npm_cache_dir_empty_means_dont_touch_npm_config() {
        assert_eq!(validate_npm_cache_dir("").unwrap(), None);
        assert_eq!(validate_npm_cache_dir("   ").unwrap(), None);
    }

    #[test]
    fn npm_cache_dir_rejects_bad_shapes_and_metacharacters() {
        for bad in [
            r"npm-cache",          // 相对路径
            r"\\server\share\c",   // UNC
            r"C:\cache\..\windows",
            r"C:\",                // 驱动器根
            r"D:\a%b",             // cmd 会展开
            r"D:\a!b",             // 延迟展开下有特殊含义
            r#"D:\a"b"#,           // 破坏引号配对
            r"D:\a#b",             // npm 的 ini 把它当注释起点（实测会被截断成 D:\a）
            r"D:\a;b",             // 同上
        ] {
            assert!(
                validate_npm_cache_dir(bad).is_err(),
                "应当拒绝这个路径: {bad}"
            );
        }
    }

    /// 长度上限比另外两处严得多（100），依据是实测的 cacache 相对深度 158：
    /// 100 + 158 = 258 < 260，超了 Windows 常规工具就删不动这棵树。
    /// 这条同时钉住「上限确实是 100 而不是照抄另一个 200」。
    #[test]
    fn npm_cache_dir_has_its_own_tighter_length_limit() {
        let ok = format!(r"D:\{}", "a".repeat(NPM_CACHE_DIR_MAX_CHARS - 3));
        assert!(
            ok.chars().count() <= NPM_CACHE_DIR_MAX_CHARS,
            "构造的路径应当在上限之内"
        );
        // 上限内：形状合法（不存在的盘符才拦不住它 —— 这里用本机必然存在的 D 或 C）
        let letter = ('C'..='Z')
            .find(|c| Path::new(&format!("{}:\\", c)).exists())
            .expect("至少有一个盘符存在");
        let ok = format!(r"{}:\{}", letter, "a".repeat(NPM_CACHE_DIR_MAX_CHARS - 3));
        assert_eq!(ok.chars().count(), NPM_CACHE_DIR_MAX_CHARS);
        assert!(validate_npm_cache_dir(&ok).is_ok(), "刚好到上限应当放行");
        let too_long = format!(r"{}:\{}", letter, "a".repeat(NPM_CACHE_DIR_MAX_CHARS - 2));
        assert!(
            validate_npm_cache_dir(&too_long).is_err(),
            "超一个字符就该拒绝，说明上限没有被放宽成 200"
        );
    }

    #[test]
    fn npm_cache_dir_accepts_real_dir_and_normalizes() {
        let dir = scratch_dir("npm-cache-ok");
        let raw = format!(r"{}\", dir.display());
        let norm = validate_npm_cache_dir(&raw)
            .expect("真实存在的目录应当通过")
            .expect("非空输入应当返回 Some");
        assert!(!norm.ends_with('\\'), "结尾分隔符应当被去掉: {norm}");
        assert_eq!(norm, dir.to_string_lossy().trim_end_matches('\\'));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 读 `cache` 键：认得注释、键值两侧空白、大小写；没设置/空值返回 None。
    #[test]
    fn npmrc_cache_value_reads_only_real_settings() {
        assert_eq!(npmrc_cache_value(""), None);
        assert_eq!(npmrc_cache_value("registry=https://x/\n"), None);
        // 行首 # / ; 是注释
        assert_eq!(npmrc_cache_value("# cache=D:\\not-real\n"), None);
        assert_eq!(npmrc_cache_value("; cache=D:\\not-real\n"), None);
        assert_eq!(
            npmrc_cache_value("registry=https://x/\ncache=D:\\npm-cache\n"),
            Some(r"D:\npm-cache".to_string())
        );
        // 键值两侧空白、键名大小写都认
        assert_eq!(
            npmrc_cache_value("  CACHE =  D:\\npm-cache  \n"),
            Some(r"D:\npm-cache".to_string())
        );
        // 空值 = 没设置（不返回空串，免得被当成「已经是这个位置」）
        assert_eq!(npmrc_cache_value("cache=\n"), None);
    }

    /// 最小行编辑：只动 `cache` 那一行，其余**逐字**保留（这是不走 `npm config set` 的
    /// 全部理由 —— 真机实测它会把注释吃掉），并保持行尾风格。
    #[test]
    fn edit_npmrc_cache_touches_only_that_line() {
        let src = "# 我的注释\r\nregistry=https://x/\n//registry.npmjs.org/:_authToken=t\n";
        let out = edit_npmrc_cache(src, Some(r"D:\npm-cache"));
        assert!(out.contains("# 我的注释"), "注释必须原样保留");
        assert!(out.contains("registry=https://x/"));
        assert!(out.contains("_authToken=t"));
        assert!(out.ends_with("cache=D:\\npm-cache\r\n"), "新行要跟着原文件的 CRLF: {out:?}");
        assert_eq!(out.matches("cache=").count(), 1);

        // 已有 cache 行：替换（不是重复追加），且值变成新的
        let src2 = "cache=D:\\old\nregistry=https://x/\n";
        let out2 = edit_npmrc_cache(src2, Some(r"E:\new"));
        assert_eq!(out2, "registry=https://x/\ncache=E:\\new\n");

        // 重复的 cache 行会被收敛成一行（ini 里后者覆盖前者，留着只会让人困惑）
        let out3 = edit_npmrc_cache("cache=A\ncache=B\n", Some("C"));
        assert_eq!(out3.matches("cache=").count(), 1);
        assert!(out3.contains("cache=C"));

        // desired = None：删掉该行，其它内容一字不改
        let out4 = edit_npmrc_cache(src2, None);
        assert_eq!(out4, "registry=https://x/\n");
        // 原本没有 cache 行、又不要求设置 → 内容不变（连结尾换行都保持）
        let src5 = "registry=https://x/";
        assert_eq!(edit_npmrc_cache(src5, None), src5);
        assert_eq!(edit_npmrc_cache("", None), "");
    }

    // ---------- npm 全局目录（prefix）与 ~/.npmrc 的最小行编辑 ----------

    /// 读 `prefix` 键：与 `cache` 同一套取值规则（注释不算、大小写与两侧空白都认、
    /// 空值 = 没设置）。
    #[test]
    fn npmrc_prefix_value_reads_only_real_settings() {
        assert_eq!(npmrc_prefix_value(""), None);
        assert_eq!(npmrc_prefix_value("registry=https://x/\n"), None);
        assert_eq!(npmrc_prefix_value("# prefix=D:\\not-real\n"), None);
        assert_eq!(npmrc_prefix_value("; prefix=D:\\not-real\n"), None);
        assert_eq!(
            npmrc_prefix_value("registry=https://x/\nprefix=D:\\DSH\\Program\\npm\n"),
            Some(r"D:\DSH\Program\npm".to_string())
        );
        assert_eq!(
            npmrc_prefix_value("  PREFIX =  D:\\DSH\\Program\\npm  \n"),
            Some(r"D:\DSH\Program\npm".to_string())
        );
        // 空值 = 没设置（别把它当成「已经是这个位置」而跳过写入）
        assert_eq!(npmrc_prefix_value("prefix=\n"), None);
        // 关键：`cache=` 行不能被当成 `prefix=` 行（两行由同一个键匹配函数区分）
        assert_eq!(npmrc_prefix_value("cache=D:\\npm-cache\n"), None);
        assert_eq!(npmrc_cache_value("prefix=D:\\npm\n"), None);
    }

    /// 最小行编辑：只动 `prefix` 那一行，其余**逐字**保留（这是不走
    /// `npm config set prefix` 的全部理由 —— 真机实测它会把注释吃掉）。
    #[test]
    fn edit_npmrc_prefix_touches_only_that_line() {
        let src = "# 我的注释\r\nregistry=https://x/\ncache=D:\\npm-cache\n";
        let out = edit_npmrc_prefix(src, Some(r"D:\DSH\Program\npm"));
        assert!(out.contains("# 我的注释"), "注释必须原样保留");
        assert!(out.contains("registry=https://x/"));
        assert!(out.contains("cache=D:\\npm-cache"), "cache 行不能被动到");
        assert!(out.ends_with("prefix=D:\\DSH\\Program\\npm\r\n"), "新行要跟着原文件的 CRLF: {out:?}");
        assert_eq!(out.matches("prefix=").count(), 1);

        // 已有 prefix 行：替换（不是重复追加）
        let out2 = edit_npmrc_prefix("prefix=D:\\old\nregistry=https://x/\n", Some(r"E:\new"));
        assert_eq!(out2, "registry=https://x/\nprefix=E:\\new\n");

        // 重复的 prefix 行会被收敛成一行（ini 里后者覆盖前者，留着只会让人困惑）
        let out3 = edit_npmrc_prefix("prefix=A\nprefix=B\n", Some("C"));
        assert_eq!(out3.matches("prefix=").count(), 1);
        assert!(out3.contains("prefix=C"));

        // desired = None：删掉该行，其它内容一字不改
        let out4 = edit_npmrc_prefix("prefix=D:\\old\nregistry=https://x/\n", None);
        assert_eq!(out4, "registry=https://x/\n");
        // 原本没有 prefix 行、又不要求设置 → 内容不变（连结尾换行都保持）
        let src5 = "registry=https://x/";
        assert_eq!(edit_npmrc_prefix(src5, None), src5);
        assert_eq!(edit_npmrc_prefix("", None), "");
    }

    /// 「家目录是不是默认值」—— 自动写用户环境变量 DSH_HOME 的**唯一判据**（没有开关）。
    /// 大小写与尾分隔符不敏感；只要不是默认那一个目录（哪怕只多一段），一律判否。
    #[test]
    fn is_default_home_dir_only_matches_the_default_home() {
        let def = default_dsh_home_dir();
        assert!(is_default_home_dir(&def));
        // 大小写 / 尾分隔符差异不算「换了家目录」——否则会白白重写一次注册表
        assert!(is_default_home_dir(&format!("{}\\", def.to_uppercase())));
        // 只多一段就不是默认（不假设 CI 上 USERPROFILE 具体是什么）
        assert!(!is_default_home_dir(&format!("{}x", def)));
        // 本机实际用的家目录 → 非默认 → 保存后要写 DSH_HOME
        assert!(!is_default_home_dir(r"D:\DSH\AppData"));
    }

    /// 源地址校验：护栏只拦「写进去与读出来不一致」的形态（非 http(s)、空白、
    /// 以及 ini 的注释起点 `#` / `;` —— pnpm 的落盘文件 auth.ini 同样按 ini 解析）。
    #[test]
    fn validate_registry_url_accepts_http_and_rejects_truncating_shapes() {
        assert_eq!(
            validate_registry_url(" https://registry.npmjs.org/ ").unwrap(),
            "https://registry.npmjs.org/"
        );
        // 尾斜杠原样保留：那是 npm/pnpm 自己写出来的形态，我们不改写
        assert_eq!(
            validate_registry_url("http://mirrors.tencent.com/npm/").unwrap(),
            "http://mirrors.tencent.com/npm/"
        );
        // 空串 / 非 http(s) 开头：之后每一次安装都会失败，必须当场拦下
        assert!(validate_registry_url("").is_err());
        assert!(validate_registry_url("   ").is_err());
        assert!(validate_registry_url("registry.npmjs.org").is_err());
        assert!(validate_registry_url("ftp://x/").is_err());
        // 空白、#、; 会变成「写的值 ≠ 读回的值」（ini 注释起点 / 断行）
        assert!(validate_registry_url("https://a b/").is_err());
        assert!(validate_registry_url("https://a#b/").is_err());
        assert!(validate_registry_url("https://a;b/").is_err());
    }

    /// 「是不是同一个目录」的判定（Windows 语义）：大小写与结尾分隔符差异都算同一个；
    /// 空串一律不算（别把「没设置」误判成「已经是这个」）。
    #[test]
    fn same_dir_ignores_case_and_trailing_separator() {
        assert!(same_dir(r"C:\Users\me\AppData\Roaming\npm", r"c:\users\me\appdata\roaming\npm\"));
        assert!(same_dir(r"D:\DSH\", r"D:\DSH"));
        assert!(!same_dir(r"D:\DSH", r"D:\DSH2"));
        assert!(!same_dir("", r"D:\DSH"));
        assert!(!same_dir(r"D:\DSH", ""));
    }

    /// Python 的安装位置比 Node 那条**多禁一整棵 `Program Files` 子树**：本程序给
    /// 官方安装程序传的是 `InstallAllUsers=0`（装给当前用户、刻意不提权），那个权限
    /// 根本写不进 Program Files —— 必须在**校验这一步**拦下，否则下载与哈希全过之后
    /// 才在安装器那里失败，报出来的只是一句「退出码 5」，看不出真正原因。
    /// 留空仍然是「用 Python 官方默认目录」= Ok(None)，不是错误。
    #[cfg(windows)]
    #[test]
    fn python_install_dir_rejects_program_files_but_keeps_custom_dirs() {
        assert!(
            validate_python_install_dir("").unwrap().is_none(),
            "留空 = 官方默认目录，必须是 Ok(None)"
        );
        // env 可能带结尾分隔符，先按 path_shape 的口径去掉；空值也当成「没设置」
        // 免得把后面几个断言的输入变成空串（空串在 validate 里是「用官方默认」）
        let pf = std::env::var("ProgramFiles")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| r"C:\Program Files".to_string());
        let pf = pf
            .trim_end_matches(|c| c == '\\' || c == '/')
            .to_string();
        assert!(
            validate_python_install_dir(&format!(r"{}\Python314", pf)).is_err(),
            "{pf}\\Python314 必须被拒（per-user 安装写不进去）"
        );
        // Program Files 根目录本身（common 那条已经拦，这里确认没被绕过）
        assert!(validate_python_install_dir(&pf).is_err());
        // x86 那棵同样禁（没有该环境变量的机器上，common/兜底字面量会接手）
        if let Ok(pf86) = std::env::var("ProgramFiles(x86)") {
            assert!(
                validate_python_install_dir(&format!(r"{}\Python314", pf86)).is_err(),
                "{pf86}\\Python314 必须被拒"
            );
        }
        // 自定义位置照常放行 —— 拦的只是 Program Files，不是「不能改位置」
        let letter = ('C'..='Z')
            .find(|c| Path::new(&format!("{}:\\", c)).exists())
            .expect("至少有一个盘符存在");
        let ok = format!(r"{}:\DSH-PythonDirTest", letter);
        assert!(
            validate_python_install_dir(&ok).is_ok(),
            "非 Program Files 的自定义目录应当放行: {ok}"
        );
    }

    // ---------- 自选背景音乐 ----------

    /// 留空 = 用内置曲。这是**合法输入**而不是错误 —— 首选项里清空那一栏
    /// 就该立刻保存成功，否则「恢复内置」按钮会变成一个报错的按钮。
    #[test]
    fn music_path_empty_means_builtin_tune() {
        assert_eq!(validate_music_path("").unwrap(), "");
        assert_eq!(validate_music_path("   ").unwrap(), "");
    }

    /// 名单内的大小写不敏感（用户从资源管理器拖进来的常常是 `Song.MP3`），
    /// 名单外的必须在**保存时**就拒 —— 那类文件「保存成功但启动页没声音」，
    /// 是最难排查的一类现象，只能提前挡。
    #[test]
    fn music_path_accepts_only_decodable_formats() {
        let ok = |ext: &str| format!(r"C:\Music\track.{ext}");
        for ext in ["mp3", "wav", "m4a", "ogg", "flac"] {
            assert!(
                validate_music_path(&ok(ext)).is_ok(),
                "{ext} 是 WebView2 能解码的格式，应当放行"
            );
        }
        assert!(
            validate_music_path(&ok("MP3")).is_ok(),
            "扩展名大小写不敏感：Song.MP3 应当放行"
        );
        for ext in ["wma", "mka", "ape", "mid", "txt", "exe"] {
            assert!(
                validate_music_path(&ok(ext)).is_err(),
                "{ext} 解不了 / 不该被执行，必须在保存时拒掉"
            );
        }
        assert!(
            validate_music_path(r"C:\Music\noext").is_err(),
            "没有扩展名的文件无法判断能不能解码，应当拒掉"
        );
    }

    /// 与其它路径字段共用同一把黑名单尺子（相对路径 / UNC / `..`）。
    /// 这个字段同样会被程序读文件，而 config.json 是明文、能被本用户下任何进程改写，
    /// 所以只在保存入口拦是不够的（见 read_startup_music 里那次复校）。
    #[test]
    fn music_path_shares_the_blacklist_with_other_path_fields() {
        for bad in [
            r"Music\track.mp3",      // 相对路径
            r"\\server\share\t.mp3", // UNC
            r"C:\Music\..\t.mp3",    // 上级跳转
        ] {
            assert!(
                validate_music_path(bad).is_err(),
                "应当拒绝这个路径: {bad}"
            );
        }
    }

    /// 路径存在**不**在这一步校验（与 dsh_path / npm_path 同款）：
    /// 用户可以先填好路径再把文件拷过来。存在性由 read_startup_music 负责，
    /// 且那里的报错文案说的是「找不到文件」，与这里的形状错误区分得开。
    #[test]
    fn music_path_does_not_require_the_file_to_exist() {
        assert!(
            validate_music_path(r"Z:\definitely\not\here\track.mp3").is_ok(),
            "不存在的路径在这一步应当放行（存在性由读取那一步管）"
        );
    }

    /// 音量越界只在读取时收敛（保存入口那道在 process.rs），
    /// 但两条路都要有 —— config.json 是明文，界面上的 max 不算边界。
    #[test]
    fn music_volume_is_clamped_into_range() {
        assert_eq!(clamp_music_volume(0), 0);
        assert_eq!(clamp_music_volume(40), 40);
        assert_eq!(clamp_music_volume(100), 100);
        assert_eq!(clamp_music_volume(101), 100);
        assert_eq!(clamp_music_volume(u32::MAX), 100);
    }

    /// 升级即生效的前提：老配置里没有这三个键时，serde(default) 必须给出
    /// 「开着 + 内置曲 + 音量 60」这套默认值，而不是 false/空/0 ——
    /// 尤其**不能**是 false：老用户升级后本该立刻听到内置曲（这是本次改动的意图）。
    #[test]
    fn startup_music_defaults_to_enabled_builtin_at_default_volume() {
        let d = Config::default();
        assert!(d.startup_music_enabled, "默认应当是开启");
        assert!(
            d.startup_music_path.is_empty(),
            "默认应当用内置曲（不预置任何音频资源文件）"
        );
        assert_eq!(d.startup_music_volume, 60);
    }
}
