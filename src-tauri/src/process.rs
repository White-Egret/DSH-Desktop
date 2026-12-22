use crate::config::{self, Config};
use crate::{detect, i18n, logger, py_bridge};
use serde::Serialize;
use std::io::{BufRead, BufReader, Read};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};
use tauri::{AppHandle, Emitter, Manager};

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// 「更新 DSH」失败诊断时保留多少行 npm 输出。
///
/// 为什么只留尾部：npm 一次全局安装会打几千行 http fetch，而**错误码总在结尾**
/// （`error code EIDLETIMEOUT` / `verbose stack Error: …`）。真机实测一次失败
/// 的更新有 4700+ 行，全留下既占内存又没意义。
///
/// 200 行足够覆盖「npm error」到「verbose exit」这一整段收尾信息。
const LOG_TAIL_LINES: usize = 200;

/// 主窗口顶部工具栏高度（逻辑像素），必须与前端 CSS 中 header 的 height 保持一致
pub const TOOLBAR_H: f64 = 43.2;

/// Windows Job Object：程序退出（含崩溃）时由内核结束整个 DSH 进程树，兜底防残留。
/// （pub(crate)：安全模式的子进程同样要放进自己的 Job，见 safe.rs）
#[cfg(windows)]
pub(crate) mod win {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
    };

    pub struct JobHandle(pub HANDLE);
    // HANDLE 为裸指针，仅在本进程内使用，跨线程移动是安全的。
    unsafe impl Send for JobHandle {}

    pub fn create_kill_on_close_job(pid: u32) -> Option<JobHandle> {
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const core::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
            if ok == 0 {
                CloseHandle(job);
                return None;
            }
            let proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if proc.is_null() {
                CloseHandle(job);
                return None;
            }
            let ok2 = AssignProcessToJobObject(job, proc);
            CloseHandle(proc);
            if ok2 == 0 {
                CloseHandle(job);
                return None;
            }
            Some(JobHandle(job))
        }
    }

    pub fn close_job(h: &JobHandle) {
        unsafe { CloseHandle(h.0) };
    }

    /// 显式强杀整棵 Job：比依赖「关句柄 → KILL_ON_JOB_CLOSE」更明确，也能拿到 BOOL 结果。
    /// 关句柄那条路仍然保留（`close_jobs`），两者互为保险。
    pub fn terminate_job(h: &JobHandle) -> bool {
        unsafe { TerminateJobObject(h.0, 0) != 0 }
    }

    /// 环境变量（这里是用户 PATH）改完之后广播 WM_SETTINGCHANGE。
    ///
    /// 为什么需要它：注册表里的用户 PATH 是所有新进程的**来源**，但 Explorer 自己也
    /// 缓存着一份环境块；不广播的话，用户从开始菜单新开的终端仍然是旧 PATH，
    /// 症状就是「程序说已经加进 PATH 了，终端里还是找不到 dsh」，要等重新登录。
    /// 广播是 Windows 成文的刷新机制（Explorer 收到后重建自己的环境块）。
    ///
    /// 用 `SMTO_ABORTIFHUNG` + 2 秒超时：这是同步消息，若某个顶层窗口卡死，
    /// 我们不该陪着它一起卡；返回 0 只代表没送到，重新登录后一样生效，故忽略结果。
    pub fn broadcast_environment_change() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            SendMessageTimeoutW, HWND_BROADCAST, SMTO_ABORTIFHUNG, WM_SETTINGCHANGE,
        };
        // LPARAM 指向 "Environment" 字符串（要求可变宽字符串，故用 Vec<u16>）
        let param: Vec<u16> = "Environment\0".encode_utf16().collect();
        let mut result: usize = 0;
        unsafe {
            SendMessageTimeoutW(
                HWND_BROADCAST,
                WM_SETTINGCHANGE,
                0,
                param.as_ptr() as isize,
                SMTO_ABORTIFHUNG,
                2000,
                &mut result,
            );
        }
    }
}

/// 全局运行状态（由 Tauri manage 注入）
pub struct AppState {
    child: Mutex<Option<Child>>,
    pid: Mutex<Option<u32>>,
    status: Mutex<String>,
    pub updating: AtomicBool,
    /// DSH 崩溃前最后一条 stderr 输出（用于在状态区显示单行错误原因）
    last_stderr: Mutex<Option<String>>,
    /// 从 DSH 输出中解析出的实际监听地址 (url, port)；就绪后优先按它加载页面
    pub detected_url: Mutex<Option<(String, u16)>>,
    /// 端点闩锁：(DSH pid, 端点)。只由 `latch_endpoint`（`parse_listening_line` 成功后）写入；
    /// `current_endpoint` 读出时**校验 pid 仍等于当前 pid**，否则视为无端点。
    /// 为什么按 pid 而不是按端口：launch token 每进程随机，跨代次复用必然 401。
    endpoint: Mutex<Option<(u32, Arc<DshEndpoint>)>>,
    /// 本代次「地址行被拒」的日志节流：同一个 DSH pid 只记一条，避免 2 秒一条刷屏。
    /// 值为已记过日志的 pid（0 = 还没记过）。
    endpoint_reject_logged: AtomicU32,
    /// 本次 DSH 进程的 spawn 时刻。会话探针用它排除「上一代崩溃留下的未关闭 turn」——
    /// 那个会话文件还在，但 mtime 早于新实例，不该算作本次的活跃任务。
    started_at: Mutex<Option<SystemTime>>,
    /// 最近一次真正交给内嵌 webview 的地址（可能带 `?token=...`）。
    /// 只在内存里：进程退出即忘，落盘的那份是 DPAPI 密文（config::set_last_url）。
    /// 用途是「同一个地址的日志行反复出现时不要反复重导航」，见 spawn_log_reader。
    /// 这里刻意不拿磁盘记录来比对：磁盘那份要解密、还可能因换用户/加密不可用而读不到，
    /// 一个只在内存里的字符串才是「刚才是谁加载的」这个问题的可靠答案。
    last_loaded_url: Mutex<String>,
    /// 自动隐藏模式下工具栏当前是否「收起」（true = 收起，内嵌 DSH 页面顶到 y=0 铺满整窗）。
    /// 这是**运行时**状态而非配置（配置里存的是 toolbar_mode 偏好）：由前端
    /// set_toolbar_hidden 命令驱动，安全模式激活时恒为 false —— 见 content_offset_for。
    pub toolbar_hidden: AtomicBool,
    /// 外壳对内嵌 DSH webview 的**期望显隐**（true = 应显示）。
    /// 弹窗（含安全模式引导横幅）可能在内嵌 webview 创建之前打开：那时 hide 请求
    /// 找不到目标会被当作 no-op 丢掉，随后 add_child 默认可见地创建页面，把带遮罩的
    /// 弹窗盖住 —— 工具栏那一条露在弹窗外，被遮罩压暗（2026-09-17 现场取证：
    /// 灰暗时 CDP 读到 safe-modal 仍 display:flex，工具栏命中 safe-modal）。
    /// 所以请求必须**先记意图再行动**：无子页面时也保留，创建/复用页面时应用最新值。
    dsh_webview_visible: AtomicBool,
    /// 主窗口客户区**逻辑尺寸**缓存 `(宽, 高)`，是内嵌 webview 几何的**唯一真值来源**：
    /// 启动时填一次，之后每次 `WindowEvent::Resized` / `ScaleFactorChanged` 用事件自带的
    /// 窗口句柄刷新（见 lib.rs）。
    ///
    /// 为什么不实时 `get_webview_window("main")` 去读：v1.3.2 日志实证 —— 首次
    /// `add_child` **之前**同样的调用能读到真实尺寸（内嵌 1460x739），`add_child`
    /// **之后**全部失败（每条几何日志都是 `客户区 NO-WINDOW` + 缩放 `-1.00`，
    /// resize 同步全部退回 1024x640 兜底 → 页面缩小跳左上）。到底是「查找返回 None」
    /// 还是「inner_size/scale_factor 报错」无从区分、也不重要：热路径不依赖这次调用即可。
    main_window_logical: Mutex<Option<(f64, f64)>>,
    /// 主窗口**句柄**缓存。与尺寸缓存同理：内嵌 webview 创建后 `get_webview_window("main")`
    /// 查找会失效，但句柄指向的 HWND / WebView 并没有被 `add_child` 销毁 —— 失效的是
    /// 「按 label 查找」这一步，不是句柄本身。热区探测（probe_toolbar_hotzone）、
    /// 托盘恢复窗口、安全模式改标题这些都需要**实时窗口状态**，无法像尺寸那样提前缓存，
    /// 只能在这里存一份启动时（查找还正常时）拿到的句柄，之后一律用这份。
    /// v1.3.3 的教训：probe 用实时查找 → 自动隐藏后工具栏永远召不回。
    main_window: Mutex<Option<tauri::WebviewWindow>>,
    /// 最近一次实际写进内嵌 webview 的顶部偏移（None = 还没写过）。
    /// 用途：区分「尺寸变了」与「收起 ↔ 展开 / 进出安全模式」这种**露边切换** ——
    /// 后者会让内嵌 webview 挪走、把工具栏那一条区域还给主 webview，而 WebView2 对
    /// 曾被相邻原生窗口完全遮住的区域会跳过合成，刚露出的那条会残留旧像素
    /// （进入安全模式时表现为「工具栏发暗，点一下/动一下才变亮」，v1.3.4 用户实测）。
    /// 检测到切换就强制主 webview 重绘一次（见 force_main_webview_repaint）。
    embed_top: Mutex<Option<f64>>,
    /// 首次运行引导安装互斥标志（同一时间只允许一个引导任务）
    pub setup_busy: AtomicBool,
    /// 当前进程是否由「开机自启」触发（main.rs 检测 --autostart 参数后置 true）。
    /// start_internal 消费此标志后置回 false，避免重复延迟。
    pub launched_by_autostart: AtomicBool,
    #[cfg(windows)]
    job: Mutex<Option<win::JobHandle>>,
    #[cfg(windows)]
    update_job: Mutex<Option<win::JobHandle>>,
}

impl AppState {
    pub fn new() -> Self {
        Self::with_autostart(false)
    }

    pub fn with_autostart(launched_by_autostart: bool) -> Self {
        Self {
            child: Mutex::new(None),
            pid: Mutex::new(None),
            status: Mutex::new("idle".to_string()),
            updating: AtomicBool::new(false),
            last_stderr: Mutex::new(None),
            detected_url: Mutex::new(None),
            endpoint: Mutex::new(None),
            endpoint_reject_logged: AtomicU32::new(0),
            started_at: Mutex::new(None),
            last_loaded_url: Mutex::new(String::new()),
            toolbar_hidden: AtomicBool::new(false),
            dsh_webview_visible: AtomicBool::new(true),
            main_window_logical: Mutex::new(None),
            main_window: Mutex::new(None),
            embed_top: Mutex::new(None),
            setup_busy: AtomicBool::new(false),
            launched_by_autostart: AtomicBool::new(launched_by_autostart),
            #[cfg(windows)]
            job: Mutex::new(None),
            #[cfg(windows)]
            update_job: Mutex::new(None),
        }
    }

    fn close_jobs(&self) {
        #[cfg(windows)]
        {
            if let Some(j) = self.job.lock().unwrap().take() {
                win::close_job(&j);
            }
        }
        #[cfg(not(windows))]
        {
            let _ = self;
        }
    }

    fn close_update_job(&self) {
        #[cfg(windows)]
        {
            if let Some(j) = self.update_job.lock().unwrap().take() {
                win::close_job(&j);
            }
        }
        #[cfg(not(windows))]
        {
            let _ = self;
        }
    }

    fn set_last_stderr(&self, line: &str) {
        *self.last_stderr.lock().unwrap() = Some(line.to_string());
    }

    /// pub(crate)：安全模式启动前也要清掉上一轮的 stderr 记忆（与日常启动同款处理）
    pub(crate) fn take_last_stderr(&self) -> Option<String> {
        self.last_stderr.lock().unwrap().take()
    }

    /// 记录主窗口客户区逻辑尺寸（启动时 / Resized / ScaleFactorChanged 时调用）。
    pub fn set_main_window_logical(&self, w: f64, h: f64) {
        *self.main_window_logical.lock().unwrap() = Some((w, h));
    }

    /// 最近一次已知的主窗口客户区逻辑尺寸；还没记录过则 None（几何走兜底）。
    pub fn main_window_logical(&self) -> Option<(f64, f64)> {
        *self.main_window_logical.lock().unwrap()
    }

    /// 记录主窗口句柄（仅启动 setup 时调用一次：此后按 label 查找会失效，见字段注释）。
    pub fn set_main_window(&self, w: tauri::WebviewWindow) {
        *self.main_window.lock().unwrap() = Some(w);
    }

    /// 启动时缓存的主窗口句柄（WebviewWindow 是可克隆的 Arc 句柄，clone 很便宜）。
    pub fn main_window(&self) -> Option<tauri::WebviewWindow> {
        self.main_window.lock().unwrap().clone()
    }

    /// 记下「刚把哪个地址交给了 webview」（含令牌的完整地址，只在内存里）
    pub(crate) fn set_last_loaded_url(&self, url: &str) {
        *self.last_loaded_url.lock().unwrap() = url.to_string();
    }

    /// 读最近一次交给 webview 的地址；没有则空串
    pub(crate) fn last_loaded_url(&self) -> String {
        self.last_loaded_url.lock().unwrap().clone()
    }

    /// 自动隐藏模式下工具栏是否处于「收起」状态（见字段注释）
    pub(crate) fn toolbar_hidden(&self) -> bool {
        self.toolbar_hidden.load(Ordering::SeqCst)
    }

    /// 写入「收起」状态（返回写入后的值，便于调用方把实际生效结果回报给前端）
    pub(crate) fn set_toolbar_hidden(&self, hidden: bool) -> bool {
        self.toolbar_hidden.store(hidden, Ordering::SeqCst);
        hidden
    }

    /// 内嵌 DSH webview 的期望显隐（见字段注释）
    pub(crate) fn dsh_webview_visible(&self) -> bool {
        self.dsh_webview_visible.load(Ordering::SeqCst)
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

// ---------- 事件 payload ----------

#[derive(Clone, Serialize)]
pub struct LogEvent {
    pub stream: String, // stdout | stderr | launcher | update
    pub line: String,
}

#[derive(Clone, Serialize)]
pub struct StatusEvent {
    pub status: String, // idle | starting | running | running-external | stopping | error | port-busy | updating
    pub pid: Option<u32>,
    pub port: u16,
    pub message: Option<String>,
    /// 当前状态是否属于安全模式实例（true 时 pid/port 均指安全模式子进程与 3081 端口）
    pub safe_mode: bool,
}

#[derive(Clone, Serialize)]
pub struct UpdateFinished {
    pub success: bool,
    pub message: String,
    /// 失败时的**可操作建议**（已本地化，可直接显示）；成功或没有识别出原因时为空串。
    ///
    /// 为什么需要它：npm 失败时只给一个退出码，真正的原因（`EIDLETIMEOUT` /
    /// `EPERM` / `ENOSPC`…）埋在几百行 http fetch 日志里。用户看到「退出码 1」
    /// 完全不知道该干什么 —— 真机实测（2026-10-22）：一次 8 分钟的更新以
    /// `Idle timeout reached for host registry.npmjs.org:443` 失败，而界面上
    /// 只有「请查看日志」。这里把常见错误码翻成人话。
    pub error_hint: String,
    /// 失败时，本次实际使用的 npm 源（供前端预填「换源重试」的输入框）。
    /// 成功或读不到时为空串。
    pub registry_used: String,
}

/// 「更新 DSH」进行中的实时进度（每秒回报一次，供页面进度区显示）
#[derive(Clone, Serialize)]
pub struct UpdateProgress {
    pub fetched: usize, // 已获取的 npm 包文件数（按 npm http fetch 日志行计数）
    pub secs: u64,      // 已用时（秒）
    pub message: String, // 已本地化的完整进度文案
}

/// 首次运行引导安装：阶段性进度（download | install | verify）
#[derive(Clone, Serialize)]
pub struct SetupStatus {
    pub phase: String,
    pub message: String,
}

/// 首次运行引导安装：最终结果（target = node | dsh | pnpm | python | python-extra）
#[derive(Clone, Serialize)]
pub struct SetupResult {
    pub target: String,
    pub success: bool,
    pub message: String,
}

/// 首选项「Python 环境」块的状态（只读，打开设置页时查一次）。
/// `basic_ok` / `extra_ok` 回答的是「那组包现在 import 得了吗」，不是「pip list 里有没有」——
/// 别的虚拟环境里装过、或文件损坏，都要以真正能 import 为准。
#[derive(Clone, Serialize)]
pub struct PythonStatus {
    pub found: bool,
    pub path: String,
    pub version: String,
    pub basic_ok: bool,
    pub extra_ok: bool,
}

/// 端口可用性检查结果
#[derive(Serialize)]
pub struct PortCheck {
    pub port: u16,
    pub in_use: bool,
}

/// 版本检测结果（来自 `npm view <pkg> dist-tags`，不是单个版本号）
#[derive(Serialize, Clone)]
pub struct VersionInfo {
    /// 本地 `dsh --version` 读到的版本
    pub local: Option<String>,
    /// dist-tag `latest`：稳定版频道
    pub latest: Option<String>,
    /// dist-tag `next`：比 latest 更新的预览频道；注册表里没有该标签时为 None
    pub next: Option<String>,
    pub error: Option<String>,
}

#[derive(Serialize)]
pub struct ConfigReport {
    #[serde(flatten)]
    pub config: Config,
    pub dsh_exists: bool,
    pub npm_exists: bool,
    pub home_exists: bool,
    pub config_path: String,
    /// 首次运行（%APPDATA%\com.dsh.desktop\config.json 尚不存在）：前端据此显示安装引导
    pub first_run: bool,
}

/// 首选项「npm 缓存位置」那一行提示所需的事实（全部来自**问 npm 自己**，不是猜的）。
#[derive(Serialize)]
pub struct NpmCacheInfo {
    /// npm 的用户级配置文件路径（`~/.npmrc`）；空 = 取不到，此时改不了
    pub userconfig: String,
    /// 该文件里 `cache=` 的值（空 = 没设置，即 npm 用默认位置）
    pub user_value: String,
    /// 本机**实际生效**的缓存目录（含环境变量 / 项目级 .npmrc 的覆盖）
    pub effective: String,
}

// ---------- 工具函数 ----------

/// Windows 控制台输出可能是 UTF-8（node）或 GBK（taskkill 等系统命令），做无损解码。
pub(crate) fn decode_console_output(bytes: &[u8]) -> String {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    let (cow, _, _) = encoding_rs::GBK.decode(bytes);
    cow.into_owned()
}

/// 统一日志出口：先镜像写入 %APPDATA%\com.dsh.desktop\desktop.log，再发到前端「日志」面板
///
/// 两条出口前都过一道会话令牌脱敏（`secret::redact`，安全审查 MEDIUM-2）：日志面板有
/// 「复制日志 / 复制错误信息」，界面上的明文等于可以被一键复制走。写入侧的函数是幂等的，
/// 与 `logger::append_line` 内部那道防线叠加也不会出现重复替换。
pub fn emit_log(app: &AppHandle, stream: &str, line: String) {
    let line = crate::secret::redact(&line);
    logger::append_line(&logger::desktop_log_path(app), &line);
    let _ = app.emit("dsh-log", LogEvent { stream: stream.to_string(), line });
}

/// 供 lib.rs（托盘回调）等其他模块写 launcher 日志，同样落盘
pub fn log_launcher(app: &AppHandle, line: &str) {
    emit_log(app, "launcher", line.to_string());
}

pub(crate) fn set_status(app: &AppHandle, status: &str, message: Option<String>) {
    let state = app.state::<AppState>();
    *state.status.lock().unwrap() = status.to_string();
    let cfg = config::load(app);
    let pid = *state.pid.lock().unwrap();
    // 安全模式激活时：状态事件里的 pid/port 换指安全实例（3081），并带 safe_mode 标记，
    // 前端据此渲染安全模式的工具栏/徽标（见 main.js applySafeUI）
    let (safe_mode, port, pid) = crate::safe::overlay_status(app, cfg.port, pid);
    let _ = app.emit(
        "dsh-status",
        StatusEvent { status: status.to_string(), pid, port, message, safe_mode },
    );
    // DSH 首次进入「运行中」的这一刻：如果 Python 桥接还挂着 pending 标记，
    // 就地把它注册进 profile（见 py_bridge::activate_pending 的时序纪律）。
    // 挂在这里而不是「安装时」是因为：安装那一刻 profile 可能还不存在、
    // 或正被运行中的 DSH 持有，两边同时初始化同一个 profile 会互相踩。
    //
    // 刻意丢到**独立线程**：`dsh plugin add` 是一次 pnpm 安装（可能几十秒到几分钟），
    // 而 set_status 在 DSH 启动链上（就绪后紧接着就 open_dsh_webview），
    // 在这里同步等会把页面打开一起拖住。pending 为空时 activate_pending 立即返回，
    // 但那个判断也不该占用启动线程。
    if status == "running" {
        let app2 = app.clone();
        std::thread::spawn(move || {
            // 先进门清理：上次「卸载办公包」时桥接进程还占着 py-bridge 目录，
            // 删不掉、留下一个空壳目录。此刻 DSH 刚起来、桥接进程**还没**被
            // 插件 spawn，目录不再被锁，空壳可以删掉。
            crate::py_bridge::cleanup_stale_bridge_dirs(&app2);
            // OnlyOffice 桥接的「待激活」走同一扇门（install 时 DSH 在跑 → 留
            // pending → 这里补注册）。office 的 activate_pending 自带「Document
            // Server 必须已安装」的硬前提，卸载后残留标记不会把插件复活。
            crate::office::cleanup_stale_office_dirs(&app2);
            // ⚠ 这条线程**必须**有 panic 兜底：activate_pending 链路里任何一处
            // panic 都会让线程无声死亡——不写日志、pending 不消费、插件永远
            // 注册不上（真机事故 2026-11-06：安装后重启，激活线程静默消失，
            // 状态行显示「已激活」——那是文件存在性判据——而 boot graph 里
            // 根本没有插件）。panic 原因必须落盘。
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::py_bridge::activate_pending(&app2);
                crate::office::cleanup_stale_office_dirs(&app2);
                crate::office::activate_pending(&app2);
            }));
            if let Err(payload) = result {
                let detail = payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "non-string panic payload".to_string());
                logger::append_line(
                    &logger::desktop_log_path(&app2),
                    &format!("[office-bridge] activate_pending panicked: {detail}"),
                );
            }
            // 记忆，技能与工具（dsh-tool-search + dsh-memory2skill）走同一扇门，但**单独
            // 包一层 catch_unwind**：上面那条链里 office 一旦 panic，跳过它就没有
            // 人接手了 —— 两条链各自兜底，一个插件的安装失败不该带走另一个的自愈。
            let mst_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::mst::cleanup_stale_mst_dirs(&app2);
                crate::mst::activate_pending(&app2);
            }));
            if let Err(payload) = mst_result {
                let detail = payload
                    .downcast_ref::<&str>()
                    .map(|s| (*s).to_string())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_else(|| "non-string panic payload".to_string());
                logger::append_line(
                    &logger::desktop_log_path(&app2),
                    &format!("[mst] activate_pending panicked: {detail}"),
                );
            }
        });
    }
}

pub(crate) fn current_status(app: &AppHandle) -> String {
    app.state::<AppState>().status.lock().unwrap().clone()
}

pub(crate) fn port_in_use(port: u16) -> bool {
    let addr: SocketAddr = format!("127.0.0.1:{}", port).parse().unwrap();
    TcpStream::connect_timeout(&addr, Duration::from_millis(500)).is_ok()
}

/// 规范化的本机服务地址
fn local_url(port: u16) -> String {
    format!("http://127.0.0.1:{}", port)
}

/// 从 DSH 输出行中提取本机监听地址，如：
///   `dsh web: http://127.0.0.1:3080`、`Local: http://localhost:3000/`
/// 返回 (规范化URL, 端口)。只接受 127.0.0.1 / localhost。
/// next 频道（0.1.2+）打印的地址带 `?token=<base64url>`（浏览器会话认证），
/// 必须整串保留，否则加载裸地址会收到 401。base64url 不含空白/引号，截断逻辑不会切到它。
///
/// 截断字符集（HIGH-1 纵深防御）：空白、`"`、`'`、`\`、反引号、`<`、`>` 与控制字符。
/// 这一行来自 DSH 的 stdout/stderr，也就是**不可信数据**（模型回复、工具结果都会进去），
/// 而解析出的地址会被交给内嵌 webview 加载。原来的集合只有空白与引号，
/// 于是 URL 里可以保留 `\`、`)`、`;` 等字符——H-1 就是靠尾部一个 `\` 转义掉
/// `window.location.replace('…')` 的闭合引号实现 JS 注入的。现在导航已改走
/// `Webview::navigate()`（不再拼 JS），这里是第二道闸：把 URL 里根本不该出现的字符切掉。
/// 注意 `\` 必须在这里截断，不能让它在 URL 里存活。
fn extract_local_url(line: &str) -> Option<(String, u16)> {
    const NEEDLE: &str = "http://";
    let mut rest = line;
    while let Some(i) = rest.find(NEEDLE) {
        let s = &rest[i..];
        let end = s
            .find(|c: char| {
                c.is_whitespace()
                    || c.is_control()
                    || matches!(c, '"' | '\'' | '\\' | '`' | '<' | '>')
            })
            .unwrap_or(s.len());
        let url = &s[..end];
        let host = url.trim_start_matches("http://");
        let authority = host.split('/').next().unwrap_or("");
        let mut it = authority.splitn(2, ':');
        let hostname = it.next().unwrap_or("");
        let port_str = it.next().unwrap_or("");
        if let Ok(p) = port_str.parse::<u16>() {
            if p > 0 && (hostname == "127.0.0.1" || hostname.eq_ignore_ascii_case("localhost")) {
                // 保留 DSH 打印的完整地址（可能带 ?token=...），不要丢掉查询串
                return Some((format!("http://{}", host), p));
            }
        }
        rest = &rest[i + NEEDLE.len()..];
    }
    None
}

/// 已校验的 DSH 端点。**只有 `parse_listening_line` 能造出它**。
///
/// 为什么值得单独一个类型：`detected_url` 是「拿去做导航」的宽松结果（任何一行带
/// `http://127.0.0.1:<port>` 的输出都会覆盖它），而端点会被用来**发请求**（签到换 cookie、
/// 请求优雅关闭）。DSH 的 stdout/stderr 里混着模型回复与工具结果（见 extract_local_url 注释），
/// 拿一条来路不明的「端口 + 令牌」去发请求，轻则 401 让人误判成「DSH 没做契约」，
/// 重则把令牌发给别的本机服务。所以这里的每个字段都单独验过，验不过就没有这个值。
pub(crate) struct DshEndpoint {
    /// 与 DSH 打印的 authority 一致（`127.0.0.1` 或 `localhost`）：签到与 API 请求的 Host 头都用它
    pub host: String,
    pub port: u16,
    /// 43 字符 base64url
    pub launch_token: String,
}

/// 端点行的拒绝原因。`Display` 只放稳定的英文短句（日志模板负责中文/英文外壳），
/// 这样 `log_endpoint_reject` 的中英文都能复用同一份原因文本，不必为每种语言各写一遍。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EndpointError {
    NoCandidate,
    BadPath,
    BadQuery,
    BadToken,
    Ambiguous,
}

impl std::fmt::Display for EndpointError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::NoCandidate => "no loopback http url in the line",
            Self::BadPath => "path is neither empty nor \"/\"",
            Self::BadQuery => "query is not exactly one \"token\" parameter",
            Self::BadToken => "token is not 43 base64url chars",
            Self::Ambiguous => "more than one candidate url in the line",
        };
        f.write_str(s)
    }
}

/// 把 DSH 打印的地址行解析成唯一一个校验过的端点。
///
/// 第一步必须是 `extract_local_url`：它已经做过截断（空白 / 引号 / `\` / 反引号 / 尖括号 /
/// 控制字符，见 HIGH-1）与 loopback 校验，这里**不复制**那套逻辑，只在它的结果上逐字段收紧。
/// 失败一律返回 Err，绝不回退成「宽松解析的结果」——宁可端点暂时不可得（优雅关闭退化为强杀），
/// 也不拿一个没验过的端口/令牌去发请求。
pub(crate) fn parse_listening_line(line: &str) -> Result<DshEndpoint, EndpointError> {
    // 先把行里所有 loopback http 候选都找出来（截断与 host/端口校验全交给 extract_local_url）。
    // 反复调用它并把 rest 推进到**已匹配那一段之后**：只按 `http://` 字面前进的话，
    // 当 extract_local_url 跳过了前面几个非法候选时，会把同一个候选重复数两遍。
    let mut candidates: Vec<(String, u16)> = Vec::new();
    let mut rest = line;
    while let Some(hit) = extract_local_url(rest) {
        let pos = rest.find(&hit.0).unwrap_or(0);
        rest = &rest[pos + hit.0.len()..];
        candidates.push(hit);
    }
    if candidates.is_empty() {
        return Err(EndpointError::NoCandidate);
    }

    // 逐字段校验每个候选，只统计**通过全部字段检查**的那些：
    // 一行里出现两个都能兑换令牌的地址 = 歧义，按不可信处理、整行作废；
    // 而「一条合法地址 + 一条别的本机地址（比如日志里回显的健康检查 URL）」不算歧义。
    let mut good: Vec<DshEndpoint> = Vec::new();
    let mut first_err = EndpointError::NoCandidate;
    for (url, port) in candidates {
        match check_endpoint_fields(&url, port) {
            Ok(ep) => good.push(ep),
            Err(e) => {
                if first_err == EndpointError::NoCandidate {
                    first_err = e;
                }
            }
        }
    }
    match good.len() {
        0 => Err(first_err),
        1 => Ok(good.pop().expect("len == 1")),
        _ => Err(EndpointError::Ambiguous),
    }
}

/// `parse_listening_line` 的逐字段部分（path / query / token）。单独拆出来只为让
/// 上面那段「多候选」逻辑读起来不绕；没有别的调用点。
fn check_endpoint_fields(url: &str, port: u16) -> Result<DshEndpoint, EndpointError> {
    // fragment 对签到没有意义（authorizeIndex 只看 pathname 与 query），但也不该让
    // `#/chat` 之类把 path/query 的判定搅乱：先切掉再验。
    let without_fragment = url.split_once('#').map(|(head, _)| head).unwrap_or(url);
    let after_scheme = without_fragment
        .strip_prefix("http://")
        .ok_or(EndpointError::NoCandidate)?;
    let authority = after_scheme.split('/').next().unwrap_or("");
    let (host, _port_text) = authority.split_once(':').ok_or(EndpointError::BadPath)?;
    // extract_local_url 已经只放行这两个 host；这里再取一次是因为 Host 头必须与 DSH
    // 打印的 authority 逐字一致（cookie 名 = "dsh-auth-" + sha256(authority)）。
    if !(host == "127.0.0.1" || host.eq_ignore_ascii_case("localhost")) {
        return Err(EndpointError::NoCandidate);
    }

    let path_and_query = &after_scheme[authority.len()..];
    let (path, query) = match path_and_query.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path_and_query, None),
    };
    // DSH 只在 pathname === "/" 时把 launch token 换成 cookie；别处兑换一律 401
    if !(path.is_empty() || path == "/") {
        return Err(EndpointError::BadPath);
    }

    let query = query.ok_or(EndpointError::BadQuery)?;
    // `tokens.length !== 1` 在 DSH 侧直接 401，所以这里要求恰好一个键：
    // 多个参数（`&`/`;`）或键名不是 token 都在这一步拦下
    if query.contains('&') || query.contains(';') {
        return Err(EndpointError::BadQuery);
    }
    let (key, token) = query.split_once('=').ok_or(EndpointError::BadQuery)?;
    if key != "token" {
        return Err(EndpointError::BadQuery);
    }

    // randomBytes(32) 的 base64url 恰好 43 字符，且不含 `%` `+` `=`（未做百分号编码，
    // 出现它们说明这行不是 DSH 的原样输出，或者被谁改过）
    let ok_token = token.len() == 43
        && token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    if !ok_token {
        return Err(EndpointError::BadToken);
    }

    Ok(DshEndpoint {
        host: host.to_string(),
        port,
        launch_token: token.to_string(),
    })
}

/// 页面地址被拒的原因。`Display` 只放稳定英文短句（与 `EndpointError` 同一考虑：
/// 原因文本只写一份，中英日志模板复用它）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UrlReject {
    Scheme,
    Host,
    Port,
    Query,
    Token,
    UserInfo,
}

impl std::fmt::Display for UrlReject {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let s = match self {
            Self::Scheme => "scheme is not http",
            Self::Host => "host is not loopback",
            Self::Port => "port is missing or does not match",
            Self::Query => "query is not exactly one token parameter",
            Self::Token => "token is not 43 base64url chars",
            Self::UserInfo => "url carries userinfo",
        };
        f.write_str(s)
    }
}

/// **页面地址的统一口径**（§14）：banner 形态（带 43 字符 token）与裸地址形态
/// （无 query）都收，其余一律拒。
///
/// 它与 `parse_listening_line` 的关系是「同一份规则、不同入口」，**不是同一个函数**：
/// 后者只用于 DSH 输出行、且要求必须有 token；而 `connect_existing` 传的是裸地址
/// `http://127.0.0.1:<port>`，塞进强校验会被 token 规则拒掉 —— 那正是 §14 说的
/// 「不能直接把 parse_listening_line 搬过去」。
///
/// `expected_port` 为 `Some(p)` 时要求端口严格等于 `p`（`remembered_url_for` 用：
/// 复用上次地址时必须仍是配置里那个端口）；`None` 时不限制（`open_dsh_webview` 用：
/// 所有导航的必经口，今天也接受别的端口的合法地址）。
pub(crate) fn validate_page_url(
    raw: &str,
    expected_port: Option<u16>,
) -> Result<tauri::Url, UrlReject> {
    let parsed = tauri::Url::parse(raw.trim()).map_err(|_| UrlReject::Scheme)?;
    if parsed.scheme() != "http" {
        return Err(UrlReject::Scheme);
    }
    // userinfo（`user:pass@host`）一律拒：本程序只会加载本机 DSH，没有任何理由带凭据，
    // 而带凭据的地址会把账号密码写进 last_url_enc 与日志。
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(UrlReject::UserInfo);
    }
    match parsed.host_str() {
        Some("127.0.0.1") | Some("localhost") => {}
        _ => return Err(UrlReject::Host),
    }
    let port = parsed.port().ok_or(UrlReject::Port)?;
    if port == 0 {
        return Err(UrlReject::Port);
    }
    if let Some(expected) = expected_port {
        if port != expected {
            return Err(UrlReject::Port);
        }
    }
    // query：空 → 允许（裸地址）；非空 → 必须恰好一个 token 且形状对
    match parsed.query() {
        None | Some("") => {}
        Some(q) => {
            if q.contains('&') || q.contains(';') {
                return Err(UrlReject::Query);
            }
            let (key, token) = q.split_once('=').ok_or(UrlReject::Query)?;
            if key != "token" {
                return Err(UrlReject::Query);
            }
            let ok = token.len() == 43
                && token
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
            if !ok {
                return Err(UrlReject::Token);
            }
        }
    }
    Ok(parsed)
}

/// 把解析成功的端点按 DSH 进程代次闩锁。
///
/// 三条「不闩」的规矩各有死法：
/// - `pid` 为 None（安全模式实例、尚未 spawn）：那时的端口属于 3081 或根本不存在，
///   闩了会让退出流程 POST 到错的进程；
/// - 端口与配置不符：配置被改过或 DSH 没听配置里的端口，此时这个地址不可能是我们要关的那个；
/// - 同 pid 已有端点：**保留先到的那个**，否则模型/工具输出里回显的一条地址就能把端点带偏。
pub(crate) fn latch_endpoint(app: &AppHandle, ep: DshEndpoint) {
    let state = app.state::<AppState>();
    let Some(pid) = *state.pid.lock().unwrap() else {
        return;
    };
    let cfg_port = config::load(app).port;
    if cfg_port != 0 && ep.port != cfg_port {
        log_launcher(
            app,
            &i18n::fmt("log_endpoint_port_mismatch", &[&ep.port, &cfg_port]),
        );
        return;
    }
    // 先在锁内把「该不该换」判完并把要记的日志准备好，出锁再记 ——
    // 锁内调用 emit_log 会把日志 IPC 拉进临界区，是不必要的锁持有时间。
    enum Outcome {
        Keep,
        Replace,
        LateMismatch(u16, u16),
    }
    let outcome = {
        let mut guard = state.endpoint.lock().unwrap();
        match guard.as_ref() {
            // 同一代次已经有端点：**保留先到的那个**。只在端口不同时留一条诊断，
            // 说明有第二条地址行试图抢位（模型/工具输出回显地址时的典型现场）。
            Some((p, prev)) if *p == pid => {
                if prev.port == ep.port {
                    Outcome::Keep
                } else {
                    Outcome::LateMismatch(ep.port, prev.port)
                }
            }
            _ => {
                *guard = Some((pid, Arc::new(ep)));
                Outcome::Replace
            }
        }
    };
    match outcome {
        Outcome::Keep => {}
        Outcome::LateMismatch(late, kept) => {
            log_launcher(
                app,
                &i18n::fmt("log_endpoint_ignored_late", &[&late, &kept]),
            );
        }
        Outcome::Replace => {
            if let Some(ep) = current_endpoint(app) {
                let authority = format!("{}:{}", ep.host, ep.port);
                log_launcher(
                    app,
                    &i18n::fmt("log_endpoint_latched", &[&authority, &pid]),
                );
            }
        }
    }
}

/// 当前代次已闩锁的端点；pid 对不上（DSH 重启 / 已停止）就当作没有。
/// 端点不跨代次复用：launch token 每进程随机，拿上一代的去请求必然 401。
pub(crate) fn current_endpoint(app: &AppHandle) -> Option<Arc<DshEndpoint>> {
    let state = app.state::<AppState>();
    let pid = (*state.pid.lock().unwrap())?;
    let guard = state.endpoint.lock().unwrap();
    match guard.as_ref() {
        Some((p, ep)) if *p == pid => Some(ep.clone()),
        _ => None,
    }
}

/// 从一条 DSH 输出行里尝试闩锁端点。
///
/// 只有行里**确实含 `http://`** 才当成「地址行候选」：DSH 的 stdout 里绝大多数行
/// （模型列表、插件日志、工具输出）本来就没有 URL，对它们报「忽略一条地址行」是假警报 ——
/// 每个 DSH 代次固定刷一条，反而把真正「有地址行但校验失败」那一条淹没。
/// 解析失败按「每个 DSH 代次最多一条」节流：这条路径跑在日志读取线程上、每行都会走。
fn latch_endpoint_from_line(app: &AppHandle, line: &str) {
    // 先做最便宜的筛选，再碰 AppState 的锁
    if !line.contains("http://") {
        return;
    }
    let state = app.state::<AppState>();
    let Some(pid) = *state.pid.lock().unwrap() else {
        return; // 安全模式实例（3081）不是我们的端点，静默跳过
    };
    match parse_listening_line(line) {
        Ok(ep) => latch_endpoint(app, ep),
        Err(e) => {
            // swap 返回旧值：等于本代次 pid 说明已经记过，跳过
            if state.endpoint_reject_logged.swap(pid, Ordering::SeqCst) != pid {
                log_launcher(app, &i18n::fmt("log_endpoint_reject", &[&e]));
            }
        }
    }
}

/// 本次 DSH 进程的 spawn 时刻（会话探针的代次基线）。没有 = 尚未成功启动过。
pub(crate) fn dsh_started_at(app: &AppHandle) -> Option<SystemTime> {
    *app.state::<AppState>().started_at.lock().unwrap()
}

/// 校验过的 DSH 家目录。
///
/// 会话探针**不能**自己拼 `%USERPROFILE%\.dsh`：家目录是可配置的，而且
/// `config.dsh_home_dir` 可能是相对路径或空串 —— `start_internal` 本身就是走
/// `config::validate_home_dir` 拿的规范值，探针必须用同一把尺子。
pub(crate) fn validated_dsh_home(app: &AppHandle) -> Option<PathBuf> {
    config::validate_home_dir(&config::load(app).dsh_home_dir)
        .ok()
        .map(PathBuf::from)
}

/// 端口可连接后，再发一个轻量 HTTP GET 确认服务真正能响应（任意响应码都算就绪）。
fn http_ready(addr: &SocketAddr) -> bool {
    use std::io::Write;
    let Ok(mut stream) = TcpStream::connect_timeout(addr, Duration::from_millis(900)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
    let req = format!(
        "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nUser-Agent: DSH-Desktop/1.0\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    );
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 128];
    matches!(stream.read(&mut buf), Ok(n) if n > 0)
}

/// 结束整个进程树：taskkill /PID <pid> /T /F（绝不使用 /IM 误杀其他程序）。
/// pub(crate)：安全模式子进程（safe.rs）的停止同样只走这一条路。
pub(crate) fn run_taskkill(pid: u32) -> Result<String, String> {
    let mut cmd = Command::new("taskkill");
    cmd.args(["/PID", &pid.to_string(), "/T", "/F"]);
    apply_no_window(&mut cmd);
    cmd.stdin(Stdio::null());
    match cmd.output() {
        Ok(out) => {
            let mut s = decode_console_output(&out.stdout);
            let se = decode_console_output(&out.stderr);
            if !se.trim().is_empty() {
                if !s.is_empty() {
                    s.push('\n');
                }
                s.push_str(&se);
            }
            if out.status.success() {
                Ok(s.trim().to_string())
            } else {
                Err(s.trim().to_string())
            }
        }
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(windows)]
pub(crate) fn apply_no_window(cmd: &mut Command) {
    use std::os::windows::process::CommandExt;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub(crate) fn apply_no_window(_cmd: &mut Command) {}

/// 子进程输出逐行读取并转发到前端日志面板（绝不吞掉 stdout/stderr）。
/// 同时落盘：所有行 → desktop.log；DSH 进程的 stdout/stderr 额外 → <DSH家目录>\logs\dsh.log
/// `fetch_counter`：可选，每读到一行 npm 的 http fetch 记录就 +1，
/// 供引导安装 DSH 时在界面上显示「已下载 N 个包文件」的进度。
///
/// pub(crate)：安全模式子进程复用同一个读取器（同样的 GBK 解码、URL 解析、
/// 日志镜像与事件转发）；只是传 dsh_file=None —— 不在 .dsh-safe 里写任何文件，
/// 保持「除凭据外全空」的原厂基线（完整输出仍落 desktop.log）。
pub(crate) fn spawn_log_reader(
    app: AppHandle,
    out: impl Read + Send + 'static,
    stream: &'static str,
    event: &'static str,
    track_stderr: bool,
    dsh_file: Option<PathBuf>,
    fetch_counter: Option<std::sync::Arc<AtomicUsize>>,
    // 可选的「输出尾部」收集器：更新失败时要从中认出错误码（见 npm_failure_hint）。
    // 只有「更新 DSH」那条路传 Some，其余调用点一律 None —— 不传就没有额外内存与锁开销。
    output_tail: Option<std::sync::Arc<std::sync::Mutex<std::collections::VecDeque<String>>>>,
) {
    std::thread::spawn(move || {
        let state = app.state::<AppState>();
        let desktop_log = logger::desktop_log_path(&app);
        let mut reader = BufReader::new(out);
        // 必须按字节切行再解码：中文 Windows 上 cmd.exe / npm 会把子命令的错误
        // 信息（如「'node' 不是内部或外部命令」）以 GBK 写进 stderr。
        // BufRead::lines() 要求整行是合法 UTF-8，遇到 GBK 字节返回 Err —— 原来的
        // `Err(_) => break` 会让整条日志流在最关键的那一行**直接中断**，
        // 用户只看到半截 npm error、看不到真正原因。这里统一走 decode_console_output。
        loop {
            let mut raw: Vec<u8> = Vec::new();
            match reader.read_until(b'\n', &mut raw) {
                Ok(0) => break,
                Ok(_) => {}
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
            while matches!(raw.last(), Some(b'\n') | Some(b'\r')) {
                raw.pop();
            }
            if raw.iter().all(|b| b.is_ascii_whitespace()) {
                continue;
            }
            let l = decode_console_output(&raw);
            // 会话令牌脱敏（安全审查 MEDIUM-2）：`l` 是**原始行**，下面只拿它做解析
            // （extract_local_url 需要完整的带令牌地址去加载页面）；所有对外可见的出口
            // —— 状态区错误行、两个日志文件、前端日志面板 —— 一律用 `shown`。
            // 令牌本身仍会进内存（detected_url / last_loaded_url）与本机 webview 的 URL，
            // 那是功能所需；不能接受的是它被写进任何文件或被复制走。
            let shown = crate::secret::redact(&l);

            // npm 的 http 日志行（loglevel=http 时形如 "npm http fetch GET 200 …"），
            // 每行代表一次 registry 请求 → 作为「已下载包文件数」的进度依据
            if let Some(c) = fetch_counter.as_ref() {
                if l.contains("http fetch") {
                    c.fetch_add(1, Ordering::Relaxed);
                }
            }

            // 「更新 DSH」失败后要能说出原因：只保留**最后 N 行**（错误码总在结尾），
            // 而不是把整场 8 分钟的几千行都攒在内存里。
            // 用 `shown`（已脱敏）而不是 `l`：这段文本会回到界面上。
            if let Some(tail) = output_tail.as_ref() {
                if let Ok(mut g) = tail.lock() {
                    // ⚠ 必须 `(*g)` 解引用：`MutexGuard` 本身没有 `push`，
                    // 方法解析不会自动穿过 Deref 去找 `VecDeque::push`。
                    (*g).push_back(shown.clone());
                    // 超出上限就从头丢：VecDeque 的 pop_front 是 O(1)
                    while g.len() > LOG_TAIL_LINES {
                        g.pop_front();
                    }
                }
            }

            if track_stderr && stream == "stderr" {
                // 状态区会显示这行、「复制错误信息」会把它拷进剪贴板 → 用脱敏后的文本
                state.set_last_stderr(&shown);
            }
            // 从 DSH 输出中解析实际监听地址（如 "dsh web: http://127.0.0.1:3080/?token=..."），
            // 就绪后优先按实际地址加载页面（要求一.8）
            if matches!(stream, "stdout" | "stderr") {
                if let Some((url, port)) = extract_local_url(&l) {
                    // 先更新并释放锁，再发日志（避免持锁期间的跨线程操作）
                    let changed = {
                        let mut guard = state.detected_url.lock().unwrap();
                        let changed = guard.as_ref().map(|(_, p)| *p) != Some(port);
                        *guard = Some((url.clone(), port));
                        changed
                    };
                    if changed {
                        emit_log(
                            &app,
                            "launcher",
                            i18n::fmt("log_detected_url", &[&url]),
                        );
                    }
                    // 兜底重导航：若这行输出晚于 HTTP 就绪判定（next 频道 loader
                    // 就绪后才打印 URL 行，可能超过就绪后的宽限期），页面已按裸地址
                    // 内嵌并显示 401——用带令牌的完整地址重新导航一次。
                    // 判重走**内存**里的「最近一次交给 webview 的地址」：磁盘记录是密文，
                    // 拿它比对要先解密、换用户后还解不开（那样每次输出都会重导航）。
                    if matches!(current_status(&app).as_str(), "running" | "running-external") {
                        if state.last_loaded_url() != url {
                            open_dsh_webview(&app, &url);
                        }
                    }
                }
                // 端点闸（S0）：与上面的 detected_url **互不影响**。解析失败不导航、
                // 不清 detected_url、不杀进程 —— 只按代次节流记一条带原因的日志。
                // 放在 URL 分支之后而不是 else 里：同一条合法 banner 会同时喂给两边。
                latch_endpoint_from_line(&app, &l);
            }
            // 落盘（失败忽略，不影响主流程）
            if let Some(f) = &dsh_file {
                logger::append_line(f, &shown);
            }
            logger::append_line(&desktop_log, &shown);
            let _ = app.emit(event, LogEvent { stream: stream.to_string(), line: shown });
        }
    });
}

/// 读取整个管道（进程退出后调用）
pub(crate) fn drain_pipe(r: &mut Option<impl Read>) -> Vec<u8> {
    let mut buf = Vec::new();
    if let Some(r) = r.as_mut() {
        let _ = r.read_to_end(&mut buf);
    }
    buf
}

// ---------- 派生子进程的安全包装（HIGH-1：配置文本不得成为 shell 令牌） ----------
//
// 根因：Rust std 拼 Windows 命令行时遵循 MSVC 规则——只在令牌含空白 / `"` / `\` 时
// 才加引号，`& | < > ^` 这类「无空白的 cmd 元字符」会原样写进命令行；而 cmd.exe
// 又会对整条命令行二次解析，于是 `extra_args` 填 `a&calc.exe` 就成了第二条命令。
//
// 修法分三层：
// 1) 非批处理目标（.exe / 无扩展名，如 curl.exe、powershell）直接 CreateProcess，
//    链路上完全没有 cmd.exe；
// 2) .cmd/.bat 只能经 cmd.exe，改由我们自己掌控引号：每个令牌成对加引号，
//    外层再用 `/d`（跳过 AutoRun 钩子）+ `/s /c "…"`（cmd 无条件剥掉最外层引号）；
// 3) 会进命令行的配置字段先过校验：参数类走白名单，路径类拒绝引号与 `% !`。
//    （cmd 即使在双引号内也会展开 `%VAR%`，所以 `%` 只能拒绝、无法转义。）

/// 允许出现在「传给 npm / DSH 的参数」里的字符。
///
/// 合法的 dsh / npm 参数只需要字母数字，以及 `- _ . , : = + @ / ~` 和路径分隔符；
/// `& | < > ^ % ! " '` 等一概拒绝 —— 宁可报清晰错误，也不让这类值进入执行路径。
fn is_safe_arg_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ',' | ':' | '=' | '+' | '@' | '/' | '\\' | '~')
}

/// 校验单个参数令牌（已按空白切分，故不含空格）。
pub(crate) fn validate_arg_token(field: &str, token: &str) -> Result<(), String> {
    if let Some(c) = token.chars().find(|c| !is_safe_arg_char(*c)) {
        return Err(i18n::fmt("err_cfg_arg_danger", &[&field, &token, &c]));
    }
    Ok(())
}

/// 校验一整串参数字段（按空白切分后逐令牌校验）。空串合法 = 没有附加参数。
pub(crate) fn validate_arg_field(field: &str, value: &str) -> Result<(), String> {
    for tok in value.split_whitespace() {
        validate_arg_token(field, tok)?;
    }
    Ok(())
}

/// 构造 DSH 的 argv。**第一段是 profile 名**（`dsh <name>` 等价于 `dsh --profile <name>`），
/// 后续顺序固定 `--port <p> --no-open`，再拼 extra_args。
///
/// 绝不在这里追加 `--profile`：实测 `dsh web --profile x` 会报
/// `select a profile only once` —— `dsh <name>` 本身已被 CLI 展开成 `--profile <name>`，
/// 再给一次就是重复选择。换 profile 只能替换第一段。
///
/// 刻意放在 `process.rs` 而不是 `profiles.rs`：`scripts/check-spawn-recursion.js`
/// 按「含 spawn 痕迹的函数」建调用图找环，P4 的 `profiles::create` 会调
/// `run_cmd_capture`（spawn 边），若 `start_internal` 又调回 `profiles::*` 就成环。
/// `profiles` 必须保持叶子。
pub(crate) fn launch_args_for(
    profile: &str,
    port: u16,
    extra: &str,
) -> Result<Vec<String>, String> {
    // 启动前再校验一次 profile：它来自配置文件，而那份 JSON 任何同用户进程都能写，
    // 本程序还会在开机自启时静默执行它。保存时的校验挡不住手改的文件。
    if let Err(e) = crate::profiles::validate_boot_name(profile) {
        return Err(i18n::fmt("err_profile_bad", &[&e.to_string()]));
    }
    let mut args: Vec<String> = vec![
        profile.to_string(),
        "--port".to_string(),
        port.to_string(),
        "--no-open".to_string(),
    ];
    for a in extra.split_whitespace() {
        validate_arg_token("extra_args", a)?;
        // `--profile` 必须在这里拦下：它会让 CLI 报「select a profile only once」，
        // 而那句错误出现在 DSH 的 stderr 里，用户完全看不懂它在说什么。
        if a == "--profile" || a.starts_with("--profile=") {
            return Err(i18n::t("err_extra_args_profile").to_string());
        }
        args.push(a.to_string());
    }
    Ok(args)
}

/// 校验要交给 cmd.exe 的可执行文件路径。
/// 只拒绝会破坏引号配对 / 触发批处理二次展开的字符（`"` `%` `!` 与控制字符）；
/// `&`、空格、括号等在成对双引号内是字面量，允许，避免误伤
/// `C:\Program Files\A & B\npm.cmd` 这类合法目录名。
pub(crate) fn validate_program_path(path: &str) -> Result<(), String> {
    for c in path.chars() {
        if c == '"' || c == '%' || c == '!' || (c as u32) < 0x20 {
            return Err(i18n::fmt("err_cfg_prog_danger", &[&path, &c]));
        }
    }
    Ok(())
}

/// 我们自己掌控引号的安全形式（仅 Windows 需要）。
#[cfg(windows)]
fn quote_token(tok: &str) -> String {
    // 裁掉尾部反斜杠：否则 `"…\"` 会让引号配对失效，后面的内容被 cmd 重新解析
    format!("\"{}\"", tok.trim_end_matches('\\'))
}

#[cfg(windows)]
fn build_cmd_line(program: &str, args: &[String]) -> String {
    let mut inner = quote_token(program);
    for a in args {
        inner.push(' ');
        inner.push_str(&quote_token(a));
    }
    format!("/d /s /c \"{inner}\"")
}

/// 只有批处理 shim（npm.cmd / dsh.cmd / *.bat）在 Windows 上必须经 cmd.exe 执行。
#[cfg(windows)]
fn needs_cmd_shim(program: &str) -> bool {
    matches!(
        Path::new(program).extension().and_then(|e| e.to_str()),
        Some(ext) if ext.eq_ignore_ascii_case("bat") || ext.eq_ignore_ascii_case("cmd")
    )
}

/// 派生「调用 npm.cmd / dsh.cmd / curl.exe 等本机 CLI」的 Command。
///
/// `.exe` 与无扩展名（如 `powershell`）直接 CreateProcess，链路上根本没有 cmd.exe；
/// 只有 `.cmd`/`.bat` 才经 cmd.exe，此时命令行由我们自己加引号（见上方注释）。
#[cfg(windows)]
pub(crate) fn command_for(program: &str, args: &[String]) -> Result<Command, String> {
    validate_program_path(program)?;
    if needs_cmd_shim(program) {
        use std::os::windows::process::CommandExt;
        let mut cmd = Command::new("cmd");
        cmd.raw_arg(build_cmd_line(program, args));
        Ok(cmd)
    } else {
        // 没有 cmd.exe 二次解析，交给 std 的标准转义（它正确处理引号与尾部反斜杠）
        let mut cmd = Command::new(program);
        cmd.args(args);
        Ok(cmd)
    }
}

#[cfg(not(windows))]
pub(crate) fn command_for(program: &str, args: &[String]) -> Result<Command, String> {
    validate_program_path(program)?;
    let mut cmd = Command::new(program);
    cmd.args(args);
    Ok(cmd)
}

/// 带超时地运行 <program> <args...> 并捕获输出（用于版本查询等小输出命令）
///
/// 对 py_bridge 可见：它要用同一条路跑 `dsh plugin --profile … add …`
/// （那条命令的输出必须能读到 —— 失败原因几乎总在那几行里）。
pub(crate) fn run_cmd_capture(
    program: &str,
    args: &[String],
    cwd: &str,
    timeout: Duration,
) -> Result<(bool, String), String> {
    let mut cmd = command_for(program, args)?;
    if !cwd.is_empty() {
        cmd.current_dir(cwd);
    }
    apply_no_window(&mut cmd);
    // 显式补全 PATH：本进程 PATH 可能是装 Node 之前的旧快照，
    // 否则 dsh.cmd / npm.cmd 派生的脚本里的裸 `node` 会找不到。
    cmd.env("PATH", detect::child_path_for(&[program]));
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| i18n::fmt("err_cmd_spawn", &[&program.to_string(), &e.to_string()]))?;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut text = decode_console_output(&drain_pipe(&mut stdout));
                let err_text = decode_console_output(&drain_pipe(&mut stderr));
                if !err_text.trim().is_empty() {
                    if !text.trim().is_empty() {
                        text.push('\n');
                    }
                    text.push_str(&err_text);
                }
                return Ok((status.success(), text));
            }
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = drain_pipe(&mut stdout);
                    let _ = drain_pipe(&mut stderr);
                    let _ = child.wait();
                    return Err(i18n::fmt("err_cmd_timeout", &[&timeout.as_secs()]));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(i18n::fmt("err_cmd_wait", &[&e.to_string()])),
        }
    }
}

/// 跑一条命令，**丢弃 stdout**、只收 stderr，并可注入环境变量。
///
/// 为什么不能复用 `run_cmd_capture`：它只在子进程退出后才读管道，而
/// `dsh --dump-config` 实测输出 34,640 字节 —— 管道写满时子进程会阻塞、
/// 最后以「超时」收场，错误还会指向错误的方向。这份 dump 我们一个字都不需要，
/// 直接 `Stdio::null()` 最省事。
///
/// 环境变量是必需的：`dsh` 用 `DSH_HOME` 决定 profile 建到哪个家目录；
/// 不显式注入就只能靠「启动器进程恰好继承了 HKCU\Environment 里的值」，GUI 首启时不一定成立。
///
/// 与 `run_cmd_capture` 一样对 py_bridge / profiles 可见（`pub(crate)`）。
/// **不要**顺手去改 `run_cmd_capture` 本身 —— 它还有十几个调用点要读 stdout。
pub(crate) fn run_cmd_quiet_in(
    program: &str,
    args: &[String],
    cwd: &str,
    envs: &[(&str, &str)],
    timeout: Duration,
) -> Result<(bool, String), String> {
    let mut cmd = command_for(program, args)?;
    if !cwd.is_empty() {
        cmd.current_dir(cwd);
    }
    apply_no_window(&mut cmd);
    // 同 run_cmd_capture：显式补全 PATH，否则 .cmd 脚本里的裸 `node` 会找不到。
    cmd.env("PATH", detect::child_path_for(&[program]));
    for (k, v) in envs {
        cmd.env(k, v);
    }
    // stdout 直接丢给操作系统丢弃，stderr 留着读失败原因
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| i18n::fmt("err_cmd_spawn", &[&program.to_string(), &e.to_string()]))?;
    let mut stderr = child.stderr.take();
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let err_text = decode_console_output(&drain_pipe(&mut stderr));
                return Ok((status.success(), err_text));
            }
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = drain_pipe(&mut stderr);
                    let _ = child.wait();
                    return Err(i18n::fmt("err_cmd_timeout", &[&timeout.as_secs()]));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(i18n::fmt("err_cmd_wait", &[&e.to_string()])),
        }
    }
}

// ---------- DSH Webview（内嵌在主窗口工具栏下方） ----------
// ---------- 工具栏模式与内容区几何（固定显示 / 自动隐藏） ----------
//
// 内嵌的 DSH 页面是一个**原生子 webview**（label="dsh"），它盖在 launcher 页面之上，
// 位置与大小只能由 Rust 设置 —— Tauri 没有暴露子 webview 的 z-order 控制，
// 所以"工具栏浮在内容之上"不可能靠 CSS 层叠实现。本程序的做法是让内容区**真的**
// 占满窗口，再用偏移把它让出来：
//   - 工具栏收起（自动隐藏）：内容区从 y=0 铺满整窗；
//   - 工具栏展开 / 固定显示：内容区整体下移一个 TOOLBAR_H。
// 这与"悬浮"在视觉上等价（工具栏不透明，展开时本来就挡住内容顶部 43.2px），
// 区别是顶部不会留下一条遮不住也点不到的空白。

/// 自动隐藏模式下的顶部触发条高度（逻辑像素）。
/// 三处必须一致：这里、前端 CSS 的 `#tb-hotzone` 高度、main.js 的 TOOLBAR_HOT_ZONE_PX。
pub const TOOLBAR_HOT_ZONE: f64 = 8.0;

/// 纯函数：由「配置里的模式 + 是否安全模式 + 工具栏是否收起」推出内容区顶部偏移。
///
/// 安全模式**强制**返回 TOOLBAR_H，这是不可绕过的硬约束：安全模式的退出入口
/// （工具栏上的「退出安全模式」按钮与琥珀色徽标）都在工具栏上，一旦让内容区铺满整窗，
/// 那个原生 webview 会把入口一起盖住，用户只能靠一条看不见的触发条自己找回来。
/// 单拎成纯函数是为了让离线单测能把这个矩阵钉死（见本文件 tests 模块）。
fn content_offset_for(mode: &str, safe_mode: bool, hidden: bool) -> f64 {
    if safe_mode {
        return TOOLBAR_H;
    }
    if mode != "auto" {
        return TOOLBAR_H;
    }
    if hidden {
        0.0
    } else {
        TOOLBAR_H
    }
}

/// 当前生效的内容区顶部偏移（读配置里的模式 + 安全模式状态 + 收起标志）
fn toolbar_content_offset(app: &AppHandle) -> f64 {
    let cfg = config::load(app);
    let hidden = app.state::<AppState>().toolbar_hidden();
    content_offset_for(&cfg.toolbar_mode, crate::safe::is_active(app), hidden)
}

/// 内容区几何取不到窗口尺寸时的兜底宽高（逻辑像素）。
/// 取兜底值本身就意味着「这个窗口没读到」，会由 `log_content_geometry` 记成
/// `客户区 NO-WINDOW`，不要在别处再复制这两个常量。
const FALLBACK_CONTENT_W: f64 = 1024.0;
const FALLBACK_CONTENT_H: f64 = 640.0;

/// 纯函数：内容区高度 = 客户区高 - 顶部偏移（负值归零）。
///
/// 内嵌 webview 是**原生子窗口**：位置写 `(0, top)`，高度就必须同步减去 `top`，
/// 让顶边 `top + h` 正好落在客户区底边。**这是本仓库最容易改反的一处**，所以单独
/// 抽成纯函数，由离线单测直接钉住方向（不启动窗口也能验）。
///
/// 方向写反（把高度写成整窗高）的后果：底边越过父客户区 `top` 像素，Windows 裁掉的
/// 正是**底部可见内容**，而 WebView2 仍按写进去的完整高度布局 →
/// 页面底部永远看不到（用户实测「固定模式下底部被切掉」，
/// resize 时表现为「拉高窗口后页面缩小跳左上」）。
fn content_height(client_h: f64, top: f64) -> f64 {
    (client_h - top).max(0.0)
}

/// 主窗口客户区的**逻辑**尺寸 `(宽, 高)`；从未记录过时返回 `None`。
///
/// 优先读 `AppState` 缓存（启动时 + 每次 Resized 刷新，见该字段注释）。
/// 缓存还没建立时（正常不会发生）退回实时读一次并回填 —— 注意这次实时读在首个
/// 内嵌 webview 创建之后会失败（v1.3.2 日志实证，见 AppState 字段注释），
/// 所以它只是冷启动兜底，绝不是热路径依赖。
fn main_client_size(app: &AppHandle) -> Option<(f64, f64)> {
    let state = app.state::<AppState>();
    if let Some(size) = state.main_window_logical() {
        return Some(size);
    }
    let win = app.get_webview_window("main")?;
    let scale = win.scale_factor().ok()?;
    let size = win.inner_size().ok()?;
    let logical: tauri::LogicalSize<f64> = size.to_logical(scale);
    state.set_main_window_logical(logical.width, logical.height);
    Some((logical.width, logical.height))
}

/// 取主窗口句柄：**优先用启动时缓存在 AppState 的那份**。
///
/// 内嵌 webview 创建后 `get_webview_window("main")` 查找会失效（见 AppState 字段注释），
/// 凡是内嵌创建之后才可能被调到的代码（热区探测、托盘恢复窗口、安全模式改标题/布局）
/// 都必须走这里，不能自己按 label 查。缓存未播种时（理论上只有 setup 之前的窗口事件
/// 才会走到）退回实时查找一次。
pub fn main_window_handle(app: &AppHandle) -> Option<tauri::WebviewWindow> {
    if let Some(state) = app.try_state::<AppState>() {
        if let Some(w) = state.main_window() {
            return Some(w);
        }
    }
    app.get_webview_window("main")
}

/// 主窗口内容区的逻辑几何 `(顶部偏移, 宽, 高)`。
///
/// 高度 = 客户区高 - 顶部偏移（见 `content_height`）；宽度用整窗宽。
/// 尺寸来自 AppState 缓存（见 `main_client_size`）；缓存从未建立（窗口尚未创建、
/// 启动预填失败）时按兜底几何，且**不会静默**：调用方随后打的 `log_toolbar_geometry`
/// 会显示 `客户区 NO-CACHE` 且内嵌尺寸正是 `1024x(640-top)` —— 从日志一眼能看出
/// 「这里退化了」，不必另外再记一条。
fn main_content_rect(app: &AppHandle) -> (f64, f64, f64) {
    let top = toolbar_content_offset(app);
    if let Some((w, client_h)) = main_client_size(app) {
        return (top, w, content_height(client_h, top));
    }
    (top, FALLBACK_CONTENT_W, content_height(FALLBACK_CONTENT_H, top))
}

/// 在主窗口内创建（或刷新）内嵌的 DSH Webview。
/// `url` 由调用方决定：优先用从 DSH 输出解析到的实际地址，否则用配置端口构造。
///
/// 安全边界（MEDIUM-4）：这个 webview 的 label 是 `dsh`，而 capabilities/default.json
/// 刻意只绑定 `webviews: ["main"]`，所以它拿不到任何 core/plugin 权限；同时它加载的是
/// `http://127.0.0.1:<port>`，在 Tauri 眼里属于 remote origin（`Webview::is_local_url`
/// 只认 tauri 自定义协议与 app 自身的 devUrl/frontendDist），而 remote origin 默认无法
/// 触达 invoke_handler 里的自定义命令。两条独立机制都依赖「不给 dsh 配 capability」这一
/// 前提：绝不要把这里的 label 加进任何 capability 的 `windows` 列表，也不要写 `remote.urls`。
///
/// 注意（1.2.3 修复）：tauri.conf.json 的 `security.freezePrototype` 已置为 false。
/// 该加固会给**所有** webview（包括这个加载远程 DSH 页面的子 webview）注入冻结
/// `Object.prototype` 的初始化脚本；DSH 前端（Monaco 主题服务 createFromParsedTheme →
/// insert）在 strict mode 下会对继承属性做赋值（`target.constructor = …`），原型冻结后
/// 抛 `TypeError: Cannot assign to read only property 'constructor'`，把
/// `conversation.chat.node` 渲染槽整体打崩——表现为「AI 回复闪一下然后消失」，
/// 而普通浏览器（原型未冻结）完全正常。freezePrototype 的本义是防原型污染攻击 Tauri IPC 桥，
/// 但 dsh webview 没有任何 capability、主窗口又是全本地静态页（动态文本一律 textContent），
/// 冻结在这里只有副作用没有防护价值，故全局关闭。请勿重新打开；若未来 Tauri 提供
/// 按 webview 豁免该脚本的 API，可再评估只对 `dsh` 关闭。
fn open_dsh_webview(app: &AppHandle, url: &str) {
    // §14：与 S0 / remembered_url_for 同一套口径。这里 expected_port 传 None ——
    // 这是所有导航的必经口，今天也接受别的端口的合法地址（连接现有服务、
    // 安全模式 3081），收紧到配置端口会造成行为回退。
    let parsed = match validate_page_url(url, None) {
        Ok(p) => p,
        Err(_) => {
            // 日志沿用既有的 log_invalid_url，不改它的语义（仍是一条「这个地址不加载」）
            emit_log(app, "launcher", i18n::fmt("log_invalid_url", &[&url.to_string()]));
            return;
        }
    };
    // 记录最近一次交给 WebView 的地址（next 频道带 ?token=... 会话令牌），
    // 供没有进程输出的场景（连接现有服务 / 页面重开）复用；只写 `last_url_enc` 一个键，
    // 且写进去的是 DPAPI 密文（安全审查 MEDIUM-2：明文绝不落盘，详见 config.rs 那段注释）。
    config::set_last_url(app, parsed.as_str());
    // 内存里另存一份明文：spawn_log_reader 用它判断「同一地址的日志行反复出现时要不要
    // 重新导航」。这样那次判断不必去解密磁盘记录，也不受「换用户后解不开」影响。
    app.state::<AppState>().set_last_loaded_url(parsed.as_str());

    // 入口探针（诊断用，见 i18n 里 log_embed_enter 的注释）。
    // 必须在分支之前、且**无条件**：它的唯一价值就是「一定出现在日志里」——
    // 用来把「根本没走到内嵌这段代码」与「走到了但几何日志被吞掉」区分开。
    let branch = if app.get_webview("dsh").is_some() {
        "refresh-existing"
    } else {
        "create-child"
    };
    emit_log(app, "launcher", i18n::fmt("log_embed_enter", &[&branch]));

    // 已存在：直接导航到当前 URL（端口可能已变更）。
    // 安全（HIGH-1 修复）：这里原来用 `wv.eval(&format!("window.location.replace('{}')", url))`，
    // 而 url 来自 DSH 子进程输出（模型回复、工具结果都可能进入 stdout/stderr，属于不可信数据）。
    // 单引号 JS 字符串里，URL 尾部的一个 `\` 就能转义掉闭合引号，后面的 `);` 再闭合 replace()
    // 并追加任意 JS —— 注进的是内嵌 DSH 页面自己的 origin（带着它的会话 cookie），
    // 于是可以读改 DSH 会话、以用户身份调用它的 Web API。capability 隔离挡不住这种 Web 层攻击。
    // 现在改走 Tauri 自带的 navigate()：URL 只作为 URL 交给 webview，**不经过任何 JS 拼接**，
    // 该注入面从根上消失。请勿再改回 eval 形式。
    if let Some(wv) = app.get_webview("dsh") {
        sync_dsh_webview_size(app);
        // 复用已存在的页面也必须重新应用显隐意图：这次 open 可能发生在弹窗打开期间
        // （如安全模式引导横幅还开着），无条件 show 会把带遮罩的弹窗重新盖住。
        sync_dsh_webview_visibility(app);
        // navigate() 按值收 Url，而下面新建 webview 的分支还要用 parsed，故 clone 一份
        if let Err(e) = wv.navigate(parsed.clone()) {
            emit_log(app, "launcher", i18n::fmt("log_load_fail", &[&e.to_string()]));
        }
        return;
    }

    // add_child 是 Window 的方法：取主窗口的 Window 句柄（unstable API）
    let Some(win) = app.get_window("main") else {
        emit_log(app, "launcher", i18n::t("log_no_main_window").to_string());
        return;
    };
    // 位置与大小都按当前工具栏模式算：自动隐藏且收起时 top = 0，内嵌页面顶到 y=0 铺满整窗；
    // 展开 / 固定显示 / 安全模式时 top = TOOLBAR_H，高度已由 main_content_rect 同步减掉 top
    // （保证「顶边 + 高度 == 客户区高」），底边不会越过客户区，不依赖父窗口裁剪兜底。
    let (top, w, h) = main_content_rect(app);
    let result = win.add_child(
        tauri::WebviewBuilder::new(
            "dsh",
            tauri::WebviewUrl::External(parsed),
        ),
        tauri::LogicalPosition::new(0.0, top),
        tauri::LogicalSize::new(w, h),
    );
    match result {
        Ok(_) => {
            // 预登记首帧偏移：add_child 之前工具栏那条从未被内嵌页遮过（无旧像素可残留），
            // 第一次 sync 不该因此触发强制重绘。
            note_embed_top(app, top);
            // 新建页面默认可见 —— 但外壳可能正开着弹窗（hide 请求当时无页面可作用）。
            // 立即按记录的意图纠正，否则带遮罩的弹窗会被盖住（安全模式灰暗的根因）。
            sync_dsh_webview_visibility(app);
            // DSH 每次停止都会销毁内嵌 webview、启动时在这里重建 —— 重建前主 webview
            // 整窗露出，但「曾被遮挡而跳过合成」的工具栏那条可能仍挂着旧帧（发暗），
            // 没有任何东西会替它刷新。这里在重建后立即补一次强制重绘
            // （立即 + 150ms 延迟，见 force_main_webview_repaint；2026-09-17 日志实证：
            // 安全模式进入走 create-child 路径，偏移检测根本不会触发）。
            force_main_webview_repaint(app);
            log_content_geometry(app, top, w, h);
        }
        Err(e) => emit_log(app, "launcher", i18n::fmt("log_embed_fail", &[&e.to_string()])),
    }
}

/// 同步内嵌 webview 的位置与大小（由主窗口 Resized 事件调用，工具栏模式变化时也调用）。
///
/// **位置是 `(0, top)`，高度是「客户区高 - top」** —— 两者必须一起设，且方向必须一致：
/// 只改大小时位置不会动，反之亦然。
///
/// 方向为什么不能反（这里写反过一次，用户实测复现）：内嵌的是**原生子窗口**，它的矩形
/// 相对父客户区。位置给 `top` 而高度给整窗高时，底边 `top + h` 会越过客户区 `top` 像素；
/// Windows 把越界部分裁掉，而**被裁掉的正是底部可见内容**，WebView2 却仍按写进去的完整
/// 高度布局 —— 于是页面底部永远看不到，resize 时表现为「页面缩小并跳到左上」。
/// 正确做法是让高度同步缩减，保证 `top + h == 客户区高`（`content_height`）。
///
/// 宽度只用整窗宽度：不要试图把「左右留白」交给这里 —— 那属于新增布局模式。
pub fn sync_dsh_webview_size(app: &AppHandle) {
    let Some(wv) = app.get_webview("dsh") else { return };
    let (top, w, h) = main_content_rect(app);
    let _ = wv.set_position(tauri::LogicalPosition::new(0.0, top));
    // h 已经是「客户区高 - top」（见 main_content_rect / content_height）
    let _ = wv.set_size(tauri::LogicalSize::new(w, h));
    // 顶部偏移发生切换（收起 ↔ 展开 / 进出安全模式）时，内嵌 webview 挪走、把工具栏那
    // 一条还给主 webview；而 WebView2 对曾被相邻原生窗口完全遮住的区域会跳过合成，
    // 刚露出的那条残留旧像素（进入安全模式 = 「工具栏发暗，点一下/动一下才变亮」）。
    // 只在偏移变化时强制重绘一次；窗口拖放 resize 期间偏移不变，不会反复触发。
    let top_changed = {
        // 先绑 state 再取锁：State  guard 是语句级临时值，直接链式取锁会 E0716
        let state = app.state::<AppState>();
        let mut last = state.embed_top.lock().unwrap();
        let changed = *last != Some(top);
        *last = Some(top);
        changed
    };
    if top_changed {
        force_main_webview_repaint(app);
    }
    log_content_geometry(app, top, w, h);
}

/// 记录「首次写进内嵌 webview 的顶部偏移」，**不触发重绘**。
/// add_child 之前工具栏那条从未被遮过，主 webview 里没有旧像素可残留；
/// 在这里预登记，免得随后第一次 sync 把 None→Some 误判成一次「露边切换」。
fn note_embed_top(app: &AppHandle, top: f64) {
    *app.state::<AppState>().embed_top.lock().unwrap() = Some(top);
}

/// 强制主 webview 重绘：立即一次 + 150ms 后补一次。
///
/// 单次为什么不够（v1.3.5 实测无效）：内嵌 webview 的移动 / 显隐是异步落到 HWND 的，
/// 立即重绘可能发生在「内嵌页还没挪走 / 还没显示」的瞬间 —— 被遮区域依然跳过合成，
/// 旧帧（典型：引导横幅遮罩留下的发暗帧，只有工具栏那条没被内嵌页盖住、看得见）
/// 继续留在缓冲里，直到用户点一下触发新帧。150ms 后内嵌页的移动早已生效，
/// 这时补刷一次，露出区域一定会被新帧替换。
///
/// 手法与 lib.rs show_main_window 的白屏兜底同款：主窗口宽度 +1、隔 10ms 还原，
/// WebView2 需要一个真实的窗口尺寸变化才会重排重绘曾被遮住的区域。
/// 只在收起/展开切换、弹窗关闭这种低频时机调用，绝不要挂进每帧路径。
fn force_main_webview_repaint(app: &AppHandle) {
    repaint_main_window_once(app);
    let app2 = app.clone();
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(150));
        let app3 = app2.clone();
        let _ = app2.run_on_main_thread(move || repaint_main_window_once(&app3));
    });
}

fn repaint_main_window_once(app: &AppHandle) {
    // 首选：让主 webview 页面内部派发 resize 事件。页面无 resize 监听（已确认），
    // 合成器却照样执行「尺寸变化 → 全量重排重绘」路径 —— 这是唯一能确定覆盖
    // 「曾被相邻原生窗口遮挡而跳过合成的区域」的手法，且完全没有窗口抖动。
    // v1.3.5 的窗口级 ±1 resize 实测无效：它只唤醒「控制器挂起」类白屏，
    // 不会强制重绘被跳过合成的残留帧（用户日志实证：重推后依旧发暗）。
    let eval_ok = app
        .get_webview("main")
        .map(|wv| wv.eval("window.dispatchEvent(new Event('resize'))").is_ok())
        .unwrap_or(false);
    if eval_ok {
        return;
    }
    // 兜底：拿不到主 webview 句柄（内嵌创建后按 label 查找的怪癖，见 AppState 注释）
    // 时退回窗口级 ±1 resize（lib.rs show_main_window 白屏兜底同款）。
    let Some(win) = main_window_handle(app) else { return };
    if let Ok(size) = win.inner_size() {
        let _ = win.set_size(tauri::PhysicalSize::new(size.width + 1, size.height));
        std::thread::sleep(std::time::Duration::from_millis(10));
        let _ = win.set_size(size);
    }
}

/// 把「外壳让内嵌页面占多大地方」记一条日志，用来排查「页面被摆小 / 留白 / 位置不对」。
///
/// 之所以值得单独记一条：内嵌页面是原生子窗口，它的实际矩形肉眼可见但**拿不到**可靠读数
/// （`Webview::size()` 在 Windows 上返回的是拿不到句柄时的兜底值，不是真实几何），
/// 而所有几何都出自 `main_content_rect`。把「外壳认为的客户端尺寸」和「实际写进去的矩形」
/// 并排记下来，页面内高对不对一眼可辨（页面应报 innerHeight ≈ 窗口内高）。
fn log_content_geometry(app: &AppHandle, top: f64, w: f64, h: f64) {
    // ⚠️ 这里**不允许**再用 `let ... else { return }` 静默退出。
    // 这行日志是「页面被摆错」唯一的外部可观测出口，守卫一旦静默，日志里就彻底没有这条记录，
    // 排查时很容易把「读不到窗口」误判成「这段代码根本没跑」（真实踩过：7 次内嵌、0 条几何日志）。
    // 现在读不到窗口也照常打一条，并把异常写进日志的取值里：
    //   窗口内高列 = -1、客户区列 = NO-CACHE  →  尺寸缓存从未建立（几何走了兜底）。
    //   缩放列 = -1.00                          →  get_webview_window("main") 读不到。
    // 注意 1.3.3 起两列来源不同：客户区/内高来自 AppState 缓存（几何真值），
    // 缩放列才探测实时查找。内嵌 webview 创建后实时查找会失败（v1.3.2 日志实证），
    // 但那不再影响写进 webview 的几何 —— 缩放列 -1.00 只是「Tauri 这个查找又坏了」的标记。
    let state = app.state::<AppState>();
    let (client_h, client_text) = match state.main_window_logical() {
        Some((cw, ch)) => (ch, format!("{:.0}x{:.0}", cw, ch)),
        None => (-1.0, "NO-CACHE".to_string()),
    };
    let scale = app
        .get_webview_window("main")
        .and_then(|win| win.scale_factor().ok())
        .unwrap_or(-1.0);
    emit_log(
        app,
        "launcher",
        i18n::fmt(
            "log_toolbar_geometry",
            &[
                &format!("{:.0}", client_h),
                &format!("{:.2}", scale),
                &format!("{:.1}", top),
                &format!("{:.0}", w),
                &format!("{:.0}", h),
                &client_text,
            ],
        ),
    );
}

// ---------- 工具栏模式：前端 ↔ 外壳的协作命令 ----------

/// 前端驱动的工具栏「收起 / 展开」。
///
/// 为什么要过 Rust：内嵌 DSH 页面是原生子 webview，它该不该铺满整窗只有外壳能改
/// （见本节开头的说明）。返回值是**实际生效**的收起状态：安全模式下恒定 false，
/// 前端用返回值纠偏自己的界面状态（避免两边不一致把工具栏盖住）。
#[tauri::command]
pub fn set_toolbar_hidden(app: AppHandle, hidden: bool) -> bool {
    let effective = hidden && !crate::safe::is_active(&app);
    app.state::<AppState>().set_toolbar_hidden(effective);
    sync_dsh_webview_size(&app);
    effective
}

/// 顶部触发条的命中探测：光标是否位于主窗口客户区顶部 `TOOLBAR_HOT_ZONE` 像素内。
///
/// 为什么必须由外壳探测：自动隐藏时内嵌 DSH 页面铺满整窗，launcher 页面（连同那条
/// 透明触发条）**收不到任何鼠标事件**，DOM 的 mouseenter 根本不会触发。
///
/// 坐标系（已核对 tao 实现，别凭直觉改）：`Window::cursor_position()` 最终调用
/// Win32 `GetCursorPos`，返回的是**屏幕物理坐标**（tao 的 `util::cursor_position`
/// 只做 GetCursorPos，不做 ScreenToClient），所以要减去 `inner_position()`
/// （客户区左上角的屏幕坐标）才是窗口内的位置，再除以 scale_factor 得到逻辑像素。
#[tauri::command]
pub fn probe_toolbar_hotzone(app: AppHandle) -> bool {
    // 必须走缓存句柄：此时内嵌 webview 早已创建，按 label 实时查找会返回 None，
    // 导致这里恒 false —— 正是「自动隐藏后工具栏永远召不回」的直接原因（v1.3.3 用户实测）。
    let Some(win) = main_window_handle(&app) else { return false };
    // 窗口被隐藏到托盘 / 已最小化时一律不算命中：此时 inner_position 没有意义，
    // 而且用户根本看不到窗口（若照常判定会出现"点一下托盘就弹出一条工具栏"的怪现象）
    if !win.is_visible().unwrap_or(false) || win.is_minimized().unwrap_or(false) {
        return false;
    }
    let (Ok(cursor), Ok(inner), Ok(scale)) =
        (win.cursor_position(), win.inner_position(), win.scale_factor())
    else {
        return false;
    };
    if scale <= 0.0 {
        return false;
    }
    let rel_y = (cursor.y - inner.y as f64) / scale;
    if rel_y < 0.0 || rel_y > TOOLBAR_HOT_ZONE {
        return false;
    }
    let width = win
        .inner_size()
        .map(|s| s.to_logical::<f64>(scale).width)
        .unwrap_or(0.0);
    let rel_x = (cursor.x - inner.x as f64) / scale;
    rel_x >= 0.0 && rel_x <= width
}

/// 切换工具栏模式（快捷键 Ctrl+Shift+H 走这条；首选项「保存」仍走 save_config）。
/// 只改 `toolbar_mode` 一个键；切到固定显示时顺手清掉「收起」状态 —— 否则内嵌页面
/// 仍按 0 偏移铺满整窗，工具栏明明是固定模式却看不出来。返回归一化后的模式。
#[tauri::command]
pub fn set_toolbar_mode(app: AppHandle, mode: String) -> Result<String, String> {
    let normalized = config::normalize_toolbar_mode(&mode);
    config::set_toolbar_mode(&app, normalized)?;
    if normalized != "auto" {
        force_toolbar_shown(&app);
    }
    emit_log(
        &app,
        "launcher",
        i18n::fmt("log_toolbar_mode_changed", &[&normalized]),
    );
    Ok(normalized.to_string())
}

/// 强制把工具栏置回「展开」并同步内容区几何。
/// 与 `set_toolbar_hidden` 的区别：这个不看模式、不接受参数，只用来消除
/// 「安全模式激活 + 上一刻还处于收起状态」这个组合（见 content_offset_for 的硬约束）。
pub(crate) fn force_toolbar_shown(app: &AppHandle) {
    app.state::<AppState>().set_toolbar_hidden(false);
    sync_dsh_webview_size(app);
}

/// 取上次记录的 DSH 页面地址（含会话令牌），仅当形状合法且端口与给定端口一致时才返回。
/// 形状：`http://127.0.0.1:<port>` 或 `http://localhost:<port>`（可带路径/查询串）。
/// 被手改、损坏、解不开（换了 Windows 用户或机器）或指向别的端口一律忽略，调用方回退到
/// 按配置端口构造的裸地址 —— 那时多走一次认证，但绝不会加载一个来路不明的地址。
fn remembered_url_for(app: &AppHandle, port: u16) -> Option<String> {
    let raw = config::last_url(app);
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // §14：与 S0 同一套口径（scheme / loopback / 端口 / query / token），
    // 并且**丢弃时记一条日志** —— 原来这里是静默 `return None`，
    // 用户只看到一个 401 页面，日志里什么都没有。
    match validate_page_url(trimmed, Some(port)) {
        Ok(parsed) => Some(parsed.as_str().to_string()),
        Err(why) => {
            log_launcher(app, &i18n::fmt("log_url_from_config_rejected", &[&why]));
            None
        }
    }
}

/// 销毁内嵌的 DSH Webview（服务停止后露出状态区）。
/// pub(crate)：安全模式退出时同样用它收起页面（两种模式共用 label="dsh" 的内嵌 webview）。
pub(crate) fn destroy_dsh_webview(app: &AppHandle) {
    if let Some(wv) = app.get_webview("dsh") {
        let _ = wv.close();
    }
}

/// 模态框（设置/日志等）打开时隐藏内嵌 webview，避免被遮挡。
///
/// 显隐意图**先落 AppState 再尝试作用**：请求到达时子页面可能尚未创建
/// （安全模式引导横幅正是在就绪前后弹出），只记不丢；等 add_child / 复用分支
/// 创建出页面时，再由 sync_dsh_webview_visibility 把最新意图补应用到它身上。
#[tauri::command]
pub fn set_dsh_webview_visible(app: AppHandle, visible: bool) -> Result<(), String> {
    app.state::<AppState>()
        .dsh_webview_visible
        .store(visible, Ordering::SeqCst);
    match app.get_webview("dsh") {
        Some(wv) => {
            // show/hide 的结果**不能吞**：Windows 上原生子窗口的显隐失败（例如句柄已失效）
            // 会让「弹窗被内嵌页盖住」表现为「点了没反应、日志里一条错都没有」——
            // 排查时唯一能分辨的就是这一行。
            if let Err(e) = if visible { wv.show() } else { wv.hide() } {
                emit_log(
                    &app,
                    "launcher",
                    i18n::fmt(
                        "log_webview_toggle_fail",
                        &[&if visible { "show" } else { "hide" }, &e.to_string()],
                    ),
                );
            }
            // 重新显示（= 弹窗关闭、内嵌页盖回来）后，主 webview 里曾带弹窗遮罩的旧帧
            // 可能留在工具栏那条的缓冲中（发暗，点一下才恢复）——延迟补一次强制重绘。
            // hide 不刷：遮罩期间主 webview 全露、本来就会正常合成。
            if visible {
                force_main_webview_repaint(&app);
            }
        }
        // 还没有内嵌页：意图已记在 AppState，等页面创建时由
        // sync_dsh_webview_visibility 补应用（这条路径正常，不是错误，故不写日志）
        None => {}
    }
    Ok(())
}

/// 把 AppState 里记录的期望显隐应用到当前内嵌 webview（无子页面时为 no-op）。
/// 在「创建 / 复用内嵌页面」的时机调用，补上页面创建之前被丢弃的 hide 请求。
/// 这里**不**触发强制重绘：显示路径的重绘由调用方（create 分支本来就刷一次）
/// 或 set_dsh_webview_visible 的 show 分支负责，避免新建路径连续刷两次。
fn sync_dsh_webview_visibility(app: &AppHandle) {
    let visible = app.state::<AppState>().dsh_webview_visible();
    if let Some(wv) = app.get_webview("dsh") {
        let _ = if visible { wv.show() } else { wv.hide() };
    }
}

/// 只刷新内嵌的 DSH 页面，不停止/重启 DSH 服务。
/// 保留当前地址（http://127.0.0.1:<配置端口>），不会重新走启动流程。
#[tauri::command]
pub fn refresh_dsh_page(app: AppHandle) -> Result<(), String> {
    let st = current_status(&app);
    if st != "running" && st != "running-external" {
        return Err(i18n::t("err_not_running_refresh").to_string());
    }

    if let Some(wv) = app.get_webview("dsh") {
        // 优先走 WebView 的 reload：window.location.reload() 保留当前 URL
        wv.eval("window.location.reload()")
            .map_err(|e| format!("Failed to reload DSH page: {}", e))?;
        emit_log(&app, "launcher", i18n::t("log_refreshed_page").to_string());
        return Ok(());
    }

    // 服务在运行但页面不存在（例如之前被销毁）：优先复用上次记录的完整地址
    // （可能带会话令牌，next 频道裸地址会 401），否则按当前端口重新打开页面。
    // 安全模式下当前端口是 3081（安全实例），不是配置里的日常端口。
    let cfg = config::load(&app);
    let port = if crate::safe::is_active(&app) { crate::safe::SAFE_PORT } else { cfg.port };
    let remembered = remembered_url_for(&app, port);
    if remembered.is_some() {
        emit_log(&app, "launcher", i18n::fmt("log_using_last_url", &[]));
    }
    open_dsh_webview(&app, &remembered.unwrap_or_else(|| local_url(port)));
    emit_log(&app, "launcher", i18n::t("log_reopened_page").to_string());
    Ok(())
}

// ---------- 启动 / 停止核心 ----------

// 前置检查（日常模式 start_internal 与安全模式 safe.rs 共用同一套判定与文案）。
// 这三个函数**无状态副作用**（不 set_status）：安全模式进入流程要在日常实例可能
// 仍在运行时先跑一遍预检，若在这里改状态会把还在跑的日常实例错误标记为 error。
// 报错后由调用方决定是否 set_status("error")。

/// Node.js 预检：
/// - 缺 node → Err（DSH 是 Node 程序，缺 node 必然失败）
/// - 版本低于 DSH 运行下限 → Err（用户明确选过「保留该版本并继续」时放行）
/// - 版本判定不出来 → 不拦，只记一条日志（宁可让 DSH 自己报错，不误伤可用环境）
pub(crate) fn precheck_node(app: &AppHandle, cfg: &Config) -> Result<(), String> {
    let env = detect::detect_all(false);
    let Some(node_path) = env.node.as_deref() else {
        return Err(i18n::t("err_node_missing").to_string());
    };
    // Node 版本：DSH 0.3.x 的运行下限是 24.22.3（engines.node = `^24.22.3 || >=26.13.1`，
    //     npm view 0.3.0-rc.4 核实）。**旧版已发布的 dsh 包不声明 engines**，
    //     所以 npm 安装阶段不拦，低于下限只在运行时炸：实测 Node 21.7.3 起不来，
    //     而旧版程序只会把 DSH 的最后一行 stderr 甩给用户。这里提前说清楚。
    // 判定不出来（读不到/解析不了版本串）时不拦，只记一条日志——
    //     宁可让 DSH 自己去报错，也不误伤一个版本串异常但实际可用的环境。
    //
    //     分两步写（先判定 needs_block、再报告）而不是把报告塞进 match 分支：
    //     分支里若直接 `return`，v（String）已被移出、又要把 match 的值当返回值，
    //     借用检查不过；而且 i18n::fmt 收的是 &[&dyn Display]，在闭包签名上纠缠
    //     &String / &str / &&str 的层数很容易再踩坑。这里只移动一次 String。
    let mut needs_block: Option<String> = None;
    match detect::quick_version(node_path, 10) {
        Some(v) if detect::node_version_at_least_min(&v) == Some(false) => {
            // 用户已明确选择「保留该版本并继续」时放行。只对**当时那条下限**有效：
            // 程序以后提高下限（NODE_MIN_VERSION 变了）会重新拦一次。
            if cfg.node_min_ack.trim() != detect::NODE_MIN_VERSION {
                needs_block = Some(v);
            }
        }
        Some(v) => {
            if detect::node_version_at_least_min(&v).is_none() {
                emit_log(
                    app,
                    "launcher",
                    i18n::fmt(
                        "log_node_version_unknown",
                        &[&v, &detect::NODE_MIN_VERSION_LABEL.to_string()],
                    ),
                );
            }
        }
        None => {
            emit_log(
                app,
                "launcher",
                i18n::fmt(
                    "log_node_version_unknown",
                    &[&"node --version".to_string(), &detect::NODE_MIN_VERSION_LABEL.to_string()],
                ),
            );
        }
    }
    if let Some(v) = needs_block {
        let min_label = detect::NODE_MIN_VERSION_LABEL.to_string();
        emit_log(
            app,
            "launcher",
            i18n::fmt("log_node_too_old_block", &[&v, &min_label]),
        );
        return Err(i18n::fmt("err_node_too_old", &[&v, &min_label]));
    }
    Ok(())
}

/// 解析要执行的 DSH 可执行文件（日常 / 安全模式启动共用）。
/// 完整的执行目标策略（绝对路径 / 非 UNC / 无 `..` / 存在 / 扩展名白名单 / 不在临时目录）。
/// 只判 is_file() 是不够的：config.json 是明文且开机自启会静默执行它，
/// 把 dsh_path 指到任何用户可写的 .exe/.cmd 就已经是「以本用户身份执行任意程序」。
pub(crate) fn resolve_dsh_prog(cfg: &Config) -> Result<String, String> {
    if cfg.dsh_path.trim().is_empty() || !Path::new(&cfg.dsh_path).is_file() {
        return Err(if cfg.dsh_path.trim().is_empty() {
            i18n::fmt("err_dsh_missing_auto", &[&cfg.package_name])
        } else {
            i18n::fmt("err_dsh_missing", &[&cfg.dsh_path, &cfg.package_name])
        });
    }
    config::validate_program_file("dsh_path", &cfg.dsh_path)
}

/// 解析用于组装子进程 PATH 的 npm 路径（日常 / 安全模式启动共用）。
/// npm 缺失只影响更新 / 版本查询，不阻止启动。但它的目录会被 child_path_for
/// 拿去拼子进程 PATH（见 detect.rs）：一个被改坏的 npm_path 等于往 DSH 的 PATH
/// 前面插入攻击者可控的目录，从而劫持 shim 里那个裸 `node`。
/// 所以校验不通过时不是「照旧用」，而是让它彻底不参与 PATH 组装。
pub(crate) fn resolve_npm_for_path(app: &AppHandle, cfg: &Config) -> String {
    match config::validate_program_file("npm_path", &cfg.npm_path) {
        Ok(p) => p,
        Err(_) => {
            emit_log(app, "launcher", i18n::t("log_npm_missing_hint").to_string());
            String::new()
        }
    }
}

/// 启动前把 office-bridge 的 pending 注册做掉（start_internal 里的调用点有完整注释）。
///
/// 只读一次 config 判标记：无标记时零开销（常态路径）。注册本身有几秒耗时
/// （npm pack + pnpm add），期间状态行显示进度——用户看到的是「启动中多了一步」，
/// 比「启动完了插件却不在」诚实。
fn register_pending_office_before_start(app: &AppHandle) {
    if !config::read_config_flag(app, "office_bridge_pending") {
        return;
    }
    // pending 是给别的 profile 留的：这里不该动状态行，也不该去激活。
    // activate_pending 内部还会再校验一次（那道是权威；这里只是让「启动中」的文案不撒谎）。
    {
        let cfg = config::load(app);
        let target = cfg.bridges_pending_profile.trim().to_string();
        let current = config::active_profile(&cfg.profile);
        if !target.is_empty() && target != current {
            return;
        }
    }
    set_status(
        app,
        "starting",
        Some(i18n::t("status_office_registering").to_string()),
    );
    // 注册链路里 pnpm / npm 是外部子进程，正常不 panic；但这条线程上 panic 不能
    // 让启动跟着死 —— 捕获、落日志、放行启动（与 set_status 钩子同一纪律）。
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::office::activate_pending(app)
    }));
    match outcome {
        // activate_pending 的成功/失败行它自己已写进 desktop.log；这里补一条 UI 日志
        Ok(Some(line)) => emit_log(app, "launcher", line),
        Ok(None) => {} // 安静路径（或它已按原因写过日志）
        Err(_) => {
            logger::append_line(
                &logger::desktop_log_path(app),
                "[office-bridge] 启动前注册 panic（不阻断启动，下次启动重试）",
            );
        }
    }
}

/// mst pre-boot 注册的结果。抽成枚举是为了让三条判据（常态零开销 / 真跑了一次 /
/// panic 被拦住）能在没有 Tauri 运行时的单测里逐条钉住 —— `AppHandle` 在 `cargo test`
/// 里造不出来，而 office 那版没有这个缝隙，所以它至今没有测试。
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PrebootOutcome {
    /// 没有 pending：常态路径，一次都没调注册（零开销）
    Skipped,
    /// 真跑了一次，带 `activate_pending` 的返回（Some = 值得上 UI 的日志行）
    Ran(Option<String>),
    /// 注册链路 panic：已捕获，调用方放行启动
    Panicked,
}

/// `register_pending_mst_before_start` 的执行体：**空列表就直接返回**（不调注册、
/// 不动状态行），非空则 panic 兜底地跑一次。与 `AppHandle` 解耦，好让单测喂合成闭包
/// —— `AppHandle` 在 `cargo test` 里造不出来，而这个判断又在启动链上，值得被钉住。
///
/// `register` 里包含「显示进度」+「真去注册」两件事，所以它只在有 pending 时被调用：
/// 常态启动连状态行都不会动（这正是验收 2 要的零开销）。
fn preboot_mst<F>(pending: &[String], register: F) -> PrebootOutcome
where
    F: FnOnce() -> Option<String>,
{
    if pending.is_empty() {
        // 常态：日常启动 99% 走到这里，除了读一次 config 什么开销都不该有
        return PrebootOutcome::Skipped;
    }
    // 注册链路会跑 pnpm / npm 子进程，正常不 panic；但这条路径在启动链上，
    // panic 绝不能把启动一起带走 —— 捕获、落日志、放行（与 office wrapper 同一纪律）。
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(register)) {
        Ok(line) => PrebootOutcome::Ran(line),
        Err(_) => PrebootOutcome::Panicked,
    }
}

/// 启动前把「记忆，技能与工具」两个插件的 pending 注册做掉（start_internal 里的
/// 调用点有完整注释）。结构逐段镜像 `register_pending_office_before_start`：
/// 判标记 → 显示进度 → panic 兜底跑注册 → 成功补一条 UI 日志、失败只落盘。
///
/// 与 office 版的两处差别（都只因为 mst 的数据形状不同，不是另立设计）：
///   ① office 用 `read_config_flag` 判「有没有 pending」；mst 的 pending 是包名列表
///      （部分失败只留没装上的那个），所以读 `pending_list` —— 判空即等价于判假。
///   ② office 把「显示进度」写在 wrapper 里、wrapper 自己判标记；这里把两件事都放进
///      `preboot_mst` 的闭包，于是**「有 pending」这个判断只有一处**，不存在
///      「wrapper 判了一次、执行体又判一次」的双重守卫与不可达分支。
fn register_pending_mst_before_start(app: &AppHandle) {
    // 读一次列表交给 preboot_mst 裁决：空 → Skipped，连状态行都不碰。
    let pending = crate::mst::pending_list(app);
    // pending 是给别的 profile 留的：同样不动状态行、不去激活（权威校验在 activate_pending）。
    if !pending.is_empty() {
        let cfg = config::load(app);
        let target = cfg.bridges_pending_profile.trim().to_string();
        let current = config::active_profile(&cfg.profile);
        if !target.is_empty() && target != current {
            return;
        }
    }
    let outcome = preboot_mst(&pending, || {
        // 只有真有活时才走到这里：先让状态行说实话，再真去注册
        set_status(
            app,
            "starting",
            Some(i18n::t("status_mst_registering").to_string()),
        );
        crate::mst::activate_pending(app)
    });
    match outcome {
        // activate_pending 的成功/失败行它自己已写进 desktop.log；这里补一条 UI 日志
        PrebootOutcome::Ran(Some(line)) => emit_log(app, "launcher", line),
        PrebootOutcome::Ran(None) => {} // 安静路径（或它已按原因写过日志）
        PrebootOutcome::Panicked => {
            logger::append_line(
                &logger::desktop_log_path(app),
                "[mst] 启动前注册 panic（不阻断启动，下次启动重试）",
            );
        }
        // 无 pending（常态）：什么都没发生，也不需要日志
        PrebootOutcome::Skipped => {}
    }
}

pub(crate) fn start_internal(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let st = current_status(app);
    if matches!(
        st.as_str(),
        // `elevating`（提权删除 pnpm，正在等 UAC）与其它几个一样属于「有任务在跑」：
        // 那条路上进程可能正持有权限去删系统目录，此时启动 DSH 会与之并发。
        // 漏掉它的症状是「提权过程中点启动居然成功了」，然后两边一起改状态。
        "starting" | "running" | "running-external" | "stopping" | "updating" | "elevating"
    ) {
        return Err(i18n::fmt("err_status_locked", &[&st]));
    }
    // 安全模式期间日常实例的启动统一由退出流程（safe.rs）接管，这里拒绝直接启动，
    // 避免两条路径同时往状态机与 3080/3081 端口上写
    if crate::safe::is_active(app) {
        return Err(i18n::t("err_safe_active_op").to_string());
    }

    // 开机自启触发：先延迟 15 秒错开系统冷启动高峰（IO 拥堵、Node/网络未就绪极易超时）
    if state.launched_by_autostart.swap(false, Ordering::SeqCst) {
        const AUTOSTART_DELAY_SECS: u64 = 15;
        emit_log(
            app,
            "launcher",
            i18n::fmt("log_autostart_wait", &[&AUTOSTART_DELAY_SECS]),
        );
        set_status(
            app,
            "starting",
            Some(i18n::fmt("status_autostart_delay", &[&AUTOSTART_DELAY_SECS])),
        );
        // 分段 sleep，期间允许用户点击「停止」取消延迟
        let total = Duration::from_secs(AUTOSTART_DELAY_SECS);
        let step = Duration::from_millis(500);
        let mut elapsed = Duration::ZERO;
        while elapsed < total {
            std::thread::sleep(step);
            elapsed += step;
            let cur = current_status(app);
            if cur != "starting" {
                emit_log(app, "launcher", i18n::t("log_autostart_cancelled").to_string());
                return Ok(());
            }
        }
        emit_log(app, "launcher", i18n::t("log_autostart_resume").to_string());
    }

    let cfg = config::load(app);

    // ---- 前置检查：依赖缺失时立即给出明确错误，绝不无限等待（要求三.3 / 四.5） ----
    // （判定逻辑在上方三个共用 helper 里，安全模式启动走同一套；这里补上状态上报）

    // 1) Node.js：DSH 是 Node 程序，缺 node 必然失败；版本低于下限同样拦截
    if let Err(msg) = precheck_node(app, &cfg) {
        set_status(app, "error", Some(msg.clone()));
        return Err(msg);
    }

    // 2) DSH 可执行文件（自动检测失败时允许用户在设置中手动选择）
    let dsh_prog = match resolve_dsh_prog(&cfg) {
        Ok(p) => p,
        Err(msg) => {
            set_status(app, "error", Some(msg.clone()));
            return Err(msg);
        }
    };

    // 3) npm 缺失只影响更新 / 版本查询，不阻止启动（校验失败时不参与 PATH 组装）
    let npm_for_path = resolve_npm_for_path(app, &cfg);

    // 4) 家目录：DSH_HOME、日志镜像目录都落在它里面，其上一级还是本进程的 cwd，
    //    所以同样在使用点校验并改用规范化后的值
    let home_dir = match config::validate_home_dir(&cfg.dsh_home_dir) {
        Ok(h) => h,
        Err(e) => {
            set_status(app, "error", Some(e.clone()));
            return Err(e);
        }
    };
    let cwd = match config::cwd_of_home(&home_dir) {
        Ok(c) => c,
        Err(e) => {
            set_status(app, "error", Some(e.clone()));
            return Err(e);
        }
    };
    if !Path::new(&cwd).is_dir() {
        let msg = i18n::fmt("err_cwd_invalid", &[&cwd, &home_dir]);
        set_status(app, "error", Some(msg.clone()));
        return Err(msg);
    }

    // 端口占用检查：绝不强杀未知进程，交给用户决策（可改端口 / 重检 / 连接现有服务）
    if port_in_use(cfg.port) {
        let msg = i18n::fmt("err_port_busy", &[&cfg.port]);
        set_status(app, "port-busy", Some(msg.clone()));
        return Err(msg);
    }

    // ---- OnlyOffice 插件：待注册必须在 spawn **之前**完成（2026-11-06 真机教训） ----
    // 安装发生在 DSH 运行期间 → 留 pending 标记；若等 set_status("running") 的钩子
    // 再注册，组件清单（boot graph）早在插件扫描完毕后就组装好了 —— 插件进不了本次
    // 清单，入口与工具都要**再**重启一次才出现。此刻 DSH 还没起、profile 无人占用，
    // 是唯一能「一次重启生效」的窗口。注册耗时几秒（npm pack + pnpm add），期间状态
    // 行显示进度；失败只记日志，绝不阻断启动（下次启动再试）。
    register_pending_office_before_start(app);

    // ---- 记忆，技能与工具（dsh-tool-search + dsh-memory2skill）：同一窗口、同一理由 ----
    // mst 之前没跟上这一步，所以它一直要重启两次才激活（2026-11-20 用户回报）。
    // 两个 wrapper 各自读自己的 pending、各自 catch_unwind：一个失败/panic 不影响
    // 另一个，也不影响启动。running 钩子里的那次调用原样保留 —— pre-boot 是加速，
    // 不是替代兜底。
    register_pending_mst_before_start(app);

    // 本轮启动前清空上一次解析到的实际地址与端点闩锁。
    // 端点必须在这里清（而不是 spawn_log_reader 里）：那个读取器被安全模式实例复用，
    // 在那边清会把日常实例刚闩上的端点一起抹掉。
    *state.detected_url.lock().unwrap() = None;
    *state.endpoint.lock().unwrap() = None;
    state.endpoint_reject_logged.store(0, Ordering::SeqCst);
    // 会话探针的代次基线：新实例启动后，旧会话文件的 mtime 一律早于它 → 不算活跃
    *state.started_at.lock().unwrap() = None;
    // 探针日志节流同样按代次复位：新实例第一次探到会话/失败都该重新记一条
    if let Some(g) = app.try_state::<crate::exit_guard::ExitGuardState>() {
        g.reset_session_log();
    }

    // 启动命令等价于："<dsh_path>" <profile> --port <port> --no-open [extra_args]
    // --no-open：DSH 官方参数，禁止其自动打开默认浏览器（Edge）
    //
    // profile 与 extra_args 都来自配置文件（%APPDATA%\com.dsh.desktop\config.json）——
    // 那是任何同用户进程都能写的明文 JSON，且本程序会在开机自启时静默执行它，
    // 所以必须在「使用点」再校验一次（保存时的校验挡不住手改/被改的文件）。
    let profile = config::active_profile(&cfg.profile);
    let launch_args = match launch_args_for(&profile, cfg.port, &cfg.extra_args) {
        Ok(v) => v,
        Err(e) => {
            set_status(app, "error", Some(e.clone()));
            return Err(e);
        }
    };
    let mut cmd = match command_for(&dsh_prog, &launch_args) {
        Ok(c) => c,
        Err(e) => {
            set_status(app, "error", Some(e.clone()));
            return Err(e);
        }
    };
    // 工作目录：DSH 家目录的上一级；DSH_HOME 指向家目录（DSH 在此读取配置）
    cmd.current_dir(&cwd);
    cmd.env("DSH_HOME", &home_dir);
    // dsh.cmd 是 npm 生成的 shim，回退分支同样依赖 PATH 里的 node。
    // ---- toolchain 改造（方案 §4.2）----
    // 受管工具与 MSVC 的环境增量**前置**在这份补好的 PATH 之前：受管 node 存在时
    // npm shim 解析到它；MSVC 部分让 DSH 自己派生的 cargo（工作区构建）能找到
    // link.exe 与 LIB。overlay 为空时 path_with_prefix 对现有 PATH 只去重、不改序，
    // 所以「什么都没装受管工具」的机器上行为与改造前完全一致。
    let tc_overlay = crate::toolchain::spawn_env(&crate::toolchain::store::toolchain_root(app));
    let spawn_path = tc_overlay.path_with_prefix(Some(
        detect::child_path_for(&[dsh_prog.as_str(), npm_for_path.as_str()]).as_os_str(),
    ));
    cmd.env("PATH", &spawn_path);
    // MSVC 的 LIB / INCLUDE 等（空 overlay 时一个都不写）
    for (k, v) in &tc_overlay.vars {
        cmd.env(k, v);
    }
    // 每次 spawn 把**实际** PATH 写进 desktop.log（方案 §4.2 风险 2 的缓解：
    // PATH 构造出问题时，事后能从日志里看到当时的真实值，而不是靠猜）
    emit_log(
        app,
        "launcher",
        i18n::fmt("log_spawn_path", &[&spawn_path.to_string_lossy()]),
    );
    apply_no_window(&mut cmd);
    // stdin 不需要输入；stdout/stderr 必须 piped 转发到日志，绝不吞掉
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let _ = state.take_last_stderr();
    let mut child = cmd
        .spawn()
        .map_err(|e| i18n::fmt("err_spawn_fail", &[&e.to_string(), &dsh_prog]))?;
    let pid = child.id();

    // DSH 输出同时镜像写入 <DSH 家目录>\logs\dsh.log（要求四.2）
    let dsh_log_file = logger::dsh_log_path(&home_dir);
    if let Some(so) = child.stdout.take() {
        spawn_log_reader(app.clone(), so, "stdout", "dsh-log", false, Some(dsh_log_file.clone()), None, None);
    }
    if let Some(se) = child.stderr.take() {
        spawn_log_reader(app.clone(), se, "stderr", "dsh-log", true, Some(dsh_log_file), None, None);
    }

    // Job Object 兜底：即使本程序异常退出，Windows 内核也会结束 DSH 进程树
    #[cfg(windows)]
    {
        if let Some(j) = win::create_kill_on_close_job(pid) {
            *state.job.lock().unwrap() = Some(j);
        }
    }

    *state.child.lock().unwrap() = Some(child);
    *state.pid.lock().unwrap() = Some(pid);
    // spawn 成功之后才写：失败路径（spawn 报错）不该留下一个「本次启动时刻」，
    // 否则下一轮探针会拿一个从未有过进程的时间戳去过滤会话。
    *state.started_at.lock().unwrap() = Some(SystemTime::now());
    set_status(app, "starting", None);

    emit_log(
        app,
        "launcher",
        i18n::fmt(
            "log_start_cmd",
            &[
                &dsh_prog,
                &profile,
                &cfg.port,
                &if cfg.extra_args.trim().is_empty() {
                    String::new()
                } else {
                    format!(" {}", cfg.extra_args)
                },
                &cwd,
                &home_dir,
                &pid,
                &logger::dsh_log_path(&home_dir).display().to_string(),
            ],
        ),
    );

    let app2 = app.clone();
    let port = cfg.port;
    // 0 = 一直等待（只要 DSH 进程还活着）；否则限制在 5 秒 ~ 1 小时之间
    let timeout_secs = cfg.health_timeout_secs;
    let timeout = if timeout_secs == 0 {
        None
    } else {
        Some(Duration::from_secs(timeout_secs.clamp(5, 3600)))
    };
    std::thread::spawn(move || {
        wait_ready_and_embed(&app2, port, timeout, false);
    });
    Ok(())
}

/// 等待 DSH 就绪：同时监控子进程存活 + 轮询 HTTP；就绪后才把 DSH 页面内嵌进主窗口。
/// 若 DSH 输出中解析到实际监听地址（如 `dsh web: http://127.0.0.1:3080`），
/// 则以实际地址为准轮询并加载。
///
/// `safe = true` 时监控的是安全模式子进程（SafeState 里的句柄，端口 3081）：
/// 就绪判定、URL 解析（含 ?token= 会话令牌）、宽限期与内嵌页面和日常模式
/// 完全是同一套逻辑，只有「进程句柄在哪」与「超时/闪退后走哪条停止路径」不同。
pub(crate) fn wait_ready_and_embed(app: &AppHandle, port: u16, timeout: Option<Duration>, safe: bool) {
    let state = app.state::<AppState>();
    let started = Instant::now();
    emit_log(
        app,
        "launcher",
        i18n::fmt(
            "log_wait_ready",
            &[
                &port,
                &match timeout {
                    Some(t) => i18n::fmt("wait_suffix_timeout", &[&t.as_secs()]),
                    None => i18n::t("wait_suffix_infinite").to_string(),
                },
            ],
        ),
    );
    loop {
        // 0) 实际监听地址优先（要求一.8）：输出中出现则切换轮询/加载目标
        //    （这里只取端口；URL 在就绪后重新读取，避免绑定一个本作用域用不到的变量）
        let detected = state.detected_url.lock().unwrap().clone();
        let poll_port = match &detected {
            Some((_, dp)) => *dp,
            None => port,
        };
        let addr: SocketAddr = format!("127.0.0.1:{}", poll_port).parse().unwrap();

        // 1) 监控子进程存活：DSH 若在端口就绪前闪退，立即终止等待并显示错误。
        //    日常 / 安全模式各自监控自己的 Child 句柄，错误处理与日志是同一条路径。
        let mut exited: Option<std::process::ExitStatus> = None;
        if safe {
            let sstate = app.state::<crate::safe::SafeState>();
            let mut guard = sstate.child.lock().unwrap();
            if let Some(child) = guard.as_mut() {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        guard.take();
                        drop(guard);
                        *sstate.pid.lock().unwrap() = None;
                        sstate.close_job();
                        exited = Some(status);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        emit_log(app, "launcher", i18n::fmt("log_proc_check_fail", &[&e.to_string()]));
                    }
                }
            } else {
                // 进程句柄已被停止操作（退出安全模式）清空，无需继续轮询
                return;
            }
        } else {
            let mut guard = state.child.lock().unwrap();
            if let Some(child) = guard.as_mut() {
                match child.try_wait() {
                    Ok(Some(status)) => {
                        guard.take();
                        drop(guard);
                        *state.pid.lock().unwrap() = None;
                        state.close_jobs();
                        exited = Some(status);
                    }
                    Ok(None) => {}
                    Err(e) => {
                        emit_log(app, "launcher", i18n::fmt("log_proc_check_fail", &[&e.to_string()]));
                    }
                }
            } else {
                // 进程句柄已被停止操作清空，无需继续轮询
                return;
            }
        }
        if let Some(exit_status) = exited {
            let last_err = state.take_last_stderr();
            let code = format!("{:?}", exit_status.code());
            emit_log(
                app,
                "launcher",
                i18n::fmt("log_exit_before_ready", &[&code]),
            );
            let mut msg = i18n::fmt("err_exit_before_ready", &[&code]);
            if let Some(e) = last_err {
                msg.push_str("：");
                msg.push_str(&e);
            }
            if safe {
                // 安全实例没了：先解除安全模式标记（标题/工具栏恢复正常），再报错误
                crate::safe::on_safe_child_died(app, Some(msg.clone()));
            }
            set_status(app, "error", Some(msg));
            return;
        }

        // 2) HTTP 就绪检查
        if http_ready(&addr) {
            // DSH（next 频道 0.1.2+）在 loader 就绪后才打印带 token 的实际地址行，
            // 会晚于 HTTP 就绪判定（那时裸地址返回 401 也算「就绪」）。就绪后先给
            // 一小段宽限期等这行输出：拿到就按完整地址内嵌；拿不到（旧版/不打印）
            // 按当前目标内嵌；宽限期内进程退出也立即结束等待。
            if state.detected_url.lock().unwrap().is_none() {
                let grace_deadline = Instant::now() + Duration::from_secs(6);
                loop {
                    if state.detected_url.lock().unwrap().is_some() {
                        break;
                    }
                    // 宽限期内进程退出也立即结束等待——按模式监控对应的 Child 句柄
                    // （安全模式监控 SafeState 的句柄；监控错对象会把宽限期立即判死）
                    let dead = if safe {
                        let sstate = app.state::<crate::safe::SafeState>();
                        let mut guard = sstate.child.lock().unwrap();
                        match guard.as_mut() {
                            Some(child) => matches!(child.try_wait(), Ok(Some(_))),
                            None => true,
                        }
                    } else {
                        let mut guard = state.child.lock().unwrap();
                        match guard.as_mut() {
                            Some(child) => matches!(child.try_wait(), Ok(Some(_))),
                            None => true,
                        }
                    };
                    if dead || Instant::now() >= grace_deadline {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
            // 重新取一次目标：宽限期内可能刚拿到实际地址（含 token）
            let detected = state.detected_url.lock().unwrap().clone();
            let (target_url, _) = match &detected {
                Some((url, dp)) => (url.clone(), *dp),
                None => (local_url(port), port),
            };
            emit_log(
                app,
                "launcher",
                i18n::fmt(
                    "log_ready_embed",
                    &[&format!("{:.0}", started.elapsed().as_secs_f64()), &target_url],
                ),
            );
            set_status(app, "running", None);
            open_dsh_webview(app, &target_url);
            return;
        }

        // 3) 超时（仅当配置了超时时间；0 表示无限等待）
        if let Some(t) = timeout {
            if started.elapsed() >= t {
                emit_log(
                    app,
                    "launcher",
                    i18n::fmt("log_timeout_stop", &[&t.as_secs()]),
                );
                let msg = i18n::fmt("err_timeout", &[&t.as_secs()]);
                if safe {
                    let _ = crate::safe::stop_safe_internal(app);
                    crate::safe::emit_safe_change(app, false, "timeout", None, Some(msg.clone()));
                } else {
                    let _ = stop_internal(app);
                }
                set_status(app, "error", Some(msg));
                return;
            }
        }

        std::thread::sleep(Duration::from_millis(500));
    }
}

/// 停止本次启动的 DSH 进程树（幂等；对"外部进程"模式只重置状态，绝不碰别人的进程）。
/// pub(crate)：安全模式进入流程也用它先把日常实例完整停掉（taskkill /T 会带走 node 子进程）。
pub(crate) fn stop_internal(app: &AppHandle) -> Result<(), String> {
    let state = app.state::<AppState>();
    let pid = state.pid.lock().unwrap().take();
    let child = state.child.lock().unwrap().take();

    if pid.is_none() && child.is_none() {
        set_status(app, "idle", None);
        return Ok(());
    }

    set_status(app, "stopping", None);
    if let Some(pid) = pid {
        emit_log(
            app,
            "launcher",
            i18n::fmt("log_stopping_tree", &[&pid]),
        );
        match run_taskkill(pid) {
            Ok(out) => {
                if !out.is_empty() {
                    emit_log(app, "launcher", i18n::fmt("log_taskkill_out", &[&out]));
                }
            }
            Err(e) => {
                emit_log(app, "launcher", i18n::fmt("log_taskkill_fail", &[&e]));
            }
        }
    }

    // 回收子进程句柄（最多等待 3 秒，避免异常情况下卡住退出流程）
    if let Some(mut child) = child {
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            match child.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
        }
    }

    state.close_jobs();
    // 服务停止后销毁内嵌页面，露出状态区
    destroy_dsh_webview(app);
    set_status(app, "idle", None);
    emit_log(app, "launcher", i18n::t("log_stopped").to_string());
    Ok(())
}

// ---------- 退出路径的进程树清理（S1/S3） ----------

/// 退出路径的完整清理：优雅终止 → 超时强杀整树 → 回收。
///
/// 与 `stop_internal`（停止按钮：立刻 taskkill + 销毁内嵌页）不同，这是**退出**专用：
/// 先给 DSH 一个自己收尾的机会，超时绝不留情。刻意复用它的零件而不改它本身 ——
/// 停止按钮的语义（立即、可重复点、带 UI 收尾）与退出流程是两件事。
///
/// 本函数恒在 helper 线程执行（见 exit_guard::perform_exit 的线程契约），
/// 所以**不调** `destroy_dsh_webview` / `set_status`：那两个是停止按钮的 UI 收尾，
/// 需要主线程，而窗口马上随 `app.exit(0)` 消失。
pub(crate) fn shutdown_dsh_tree(app: &AppHandle, graceful_wait: Duration) {
    let state = app.state::<AppState>();

    // ---- 1. 优雅终止：只在「这是我们自己启动的 DSH」时发 ----
    // 注意顺序：**先**取端点再 take pid。`current_endpoint` 的判定是「闩锁里的 pid
    // 仍等于当前 pid」，而 take 之后当前 pid 就是 None —— 先 take 再取端点，永远
    // 拿不到端点，优雅关闭就成了死分支（设计文档 §7.1 骨架里的顺序有这个坑）。
    let pid = *state.pid.lock().unwrap();
    if pid.is_some() {
        graceful_signal(app);
    }
    let pid = state.pid.lock().unwrap().take();
    let mut child = state.child.lock().unwrap().take();

    // 回包时机不重要：以**进程真的退出**为准，一直轮询到 deadline。
    if let Some(c) = child.as_mut() {
        let deadline = Instant::now() + graceful_wait;
        while Instant::now() < deadline {
            match c.try_wait() {
                Ok(Some(_)) | Err(_) => break,
                Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            }
        }
    }

    // ---- 2. 超时强杀：绝不只杀父进程 ----
    let alive = child
        .as_mut()
        .map(|c| matches!(c.try_wait(), Ok(None)))
        .unwrap_or(false);
    #[cfg(windows)]
    if alive {
        if let Some(job) = state.job.lock().unwrap().as_ref() {
            let _ = win::terminate_job(job);
        }
    }
    // 降级兜底（Job 句柄缺失 / OpenProcess 失败等异常路径）：既有 taskkill /T /F。
    // 绝不用 /IM —— 那是按映像名杀，会连用户自己开的同名进程一起干掉。
    let still_alive = child
        .as_mut()
        .map(|c| matches!(c.try_wait(), Ok(None)))
        .unwrap_or(false);
    if still_alive {
        if let Some(p) = pid {
            let _ = run_taskkill(p);
        }
    }

    // ---- 3. 回收句柄 + 收尾 ----
    if let Some(mut c) = child {
        let _ = c.wait();
    }
    state.close_jobs(); // 关 Job 句柄（KILL_ON_JOB_CLOSE 二次保险）
    // 「更新 DSH」的 npm 跑在**另一个** Job 里（update_job）。强制退出时它可能还在下载：
    // 不在这里关掉，就只剩「壳进程退出 → 内核关句柄」这一条兜底 —— 而那条路在
    // create_kill_on_close_job 失败（OpenProcess 被拒 / Job 配额限制）时根本不成立，
    // 于是 npm 会变成孤儿继续覆盖 DSH 的安装目录，而重启后的 DSH 正在用那个目录。
    // 真机取证（2026-10-29）：更新下载中点 X 强制退出，日志里没有任何 npm 被终止的记录。
    state.close_update_job();
    crate::safe::cleanup_safe_sync(app); // 安全模式实例同样要清（纯进程操作，线程安全）
}

/// 优雅终止：Windows 上只有「DSH 自己的 HTTP 关闭端点」这一条可靠路径
/// （控制台 Ctrl 事件需要 AttachConsole 且只对同控制台进程组生效，见设计文档 §7.3）。
///
/// 端点只能来自 `current_endpoint` —— 也就是 S0 校验并**按代次闩锁**的那一个。
/// 拿不到就什么都不发，直接进强杀：退回 config.port + 空令牌只会换来一个 401
/// 和一句误导性的错误日志。
fn graceful_signal(app: &AppHandle) {
    let Some(ep) = current_endpoint(app) else {
        log_launcher(
            app,
            &i18n::fmt("log_graceful_skip", &[&"no latched DSH endpoint"]),
        );
        return;
    };
    // 1) token → cookie（GET /?token=… 期望 303 + set-cookie）
    let sign_in_path = format!("/?token={}", ep.launch_token);
    let cookie = match http_once(&ep, "GET", &sign_in_path, None, HTTP_TIMEOUT) {
        Some(reply) => match reply.set_cookie.as_deref().and_then(cookie_pair) {
            Some(c) => c,
            None => {
                log_launcher(
                    app,
                    &i18n::fmt("log_graceful_failed", &[&reply.status]),
                );
                return;
            }
        },
        None => {
            log_launcher(app, &i18n::fmt("log_graceful_skip", &[&"sign-in request failed"]));
            return;
        }
    };
    // 2) POST /api/desktop/shutdown（期望 202）。404 是**今天的预期结果**：
    //    契约还没落地 → 立刻放弃优雅阶段、进强杀，不重试、不退避。
    match http_once(&ep, "POST", "/api/desktop/shutdown", Some(&cookie), HTTP_TIMEOUT) {
        Some(reply) if reply.status == 202 => {}
        Some(reply) => {
            log_launcher(app, &i18n::fmt("log_graceful_failed", &[&reply.status]));
        }
        None => {
            log_launcher(app, &i18n::fmt("log_graceful_skip", &[&"shutdown request failed"]));
        }
    }
}

/// 签到与关闭共用的超时：两个请求各自 800 ms，最坏 1.6 s 就放弃优雅阶段。
const HTTP_TIMEOUT: Duration = Duration::from_millis(800);

/// 一次请求的解析结果。只保留退出流程真正用到的两个字段 —— 这里不是通用 HTTP 客户端，
/// 不解析 body、不跟重定向、不缓存连接。
#[derive(Debug, Clone, PartialEq, Eq)]
struct HttpReply {
    status: u16,
    /// 已剥掉属性（`Path` / `Max-Age` …）与尾部 CRLF 的 `name=value`
    set_cookie: Option<String>,
}

/// 手写一次 HTTP/1.1 请求（与 `http_ready` 同款 TcpStream 风格，零新依赖）。
///
/// `Host` 头必须与 DSH 打印的 authority 一致：cookie 名是 `dsh-auth-` + sha256(authority)，
/// 写成 `localhost` 而 DSH 打印的是 `127.0.0.1`（或反过来）会拿到另一个 cookie 名。
fn http_once(
    ep: &DshEndpoint,
    method: &str,
    path: &str,
    cookie: Option<&str>,
    timeout: Duration,
) -> Option<HttpReply> {
    let addr: SocketAddr = format!("127.0.0.1:{}", ep.port).parse().ok()?;
    let mut stream = TcpStream::connect_timeout(&addr, timeout).ok()?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let mut req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {}:{}\r\nUser-Agent: DSH-Desktop/1.0\r\nAccept: */*\r\nConnection: close\r\n",
        ep.host, ep.port
    );
    if let Some(c) = cookie {
        req.push_str(&format!("Cookie: {c}\r\n"));
    }
    req.push_str("\r\n");
    use std::io::Write;
    stream.write_all(req.as_bytes()).ok()?;
    // 只需要状态行与头部：读到空行就够，body 一概不读（`Connection: close` 保证对端会收尾）
    let mut raw = Vec::new();
    let mut buf = [0u8; 512];
    loop {
        match stream.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if raw.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
                if raw.len() > 16 * 1024 {
                    break; // 头部异常巨大：当作解析失败，绝不无限读
                }
            }
            Err(_) => break,
        }
    }
    parse_http_reply(&raw)
}

/// 从原始字节里解析状态码与第一个 `set-cookie`。拆成纯函数是为了能喂字节数组做单测
/// （真开 socket 的集成测试见文件末尾的 `#[ignore]` 用例）。
fn parse_http_reply(raw: &[u8]) -> Option<HttpReply> {
    let text = String::from_utf8_lossy(raw);
    let mut lines = text.split("\r\n");
    let status_line = lines.next()?;
    // "HTTP/1.1 303 See Other"
    let mut parts = status_line.split_whitespace();
    let version = parts.next()?;
    if !version.starts_with("HTTP/") {
        return None;
    }
    let status: u16 = parts.next()?.parse().ok()?;
    // 状态码必须是三位：读超时留下的半截状态行（`HTTP/1.1 2`）能被 parse 成 2，
    // 那样「读超时」就会被当成一个真实回包混进后续判断。
    if !(100..1000).contains(&status) {
        return None;
    }
    let mut set_cookie = None;
    for line in lines {
        if line.is_empty() {
            break; // 头部结束
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("set-cookie") {
            let pair = cookie_pair(value.trim());
            if pair.is_some() {
                set_cookie = pair;
                break; // 只取第一个（DSH 只会设一个认证 cookie）
            }
        }
    }
    Some(HttpReply { status, set_cookie })
}

/// `dsh-auth-xxx=yyyy; Path=/; HttpOnly` → `dsh-auth-xxx=yyyy`
fn cookie_pair(raw: &str) -> Option<String> {
    let pair = raw.split(';').next()?.trim();
    let (name, value) = pair.split_once('=')?;
    if name.trim().is_empty() || value.trim().is_empty() {
        return None;
    }
    Some(pair.to_string())
}

// ---------- Tauri Commands ----------

#[tauri::command]
pub fn get_config(app: AppHandle) -> ConfigReport {
    let cfg = config::load(&app);
    let first_run = !config::config_path(&app).exists();
    ConfigReport {
        dsh_exists: Path::new(&cfg.dsh_path).is_file(),
        npm_exists: Path::new(&cfg.npm_path).is_file(),
        home_exists: Path::new(&cfg.dsh_home_dir).is_dir(),
        config_path: config::config_path(&app).to_string_lossy().to_string(),
        first_run,
        config: cfg,
    }
}

/// 把首选项里的「npm 缓存位置」同步进 npm 自己的用户配置（`~/.npmrc` 的 `cache=` 一行），
/// 返回一条**说清到底动没动**的消息（未变更 / 已写入 / 已删除），由前端直接提示。
///
/// 为什么单独一条命令、而不是并进 save_config：这一步会 spawn npm（问 userconfig 路径）、
/// 还会改用户家目录里的文件，失败原因（读不成 UTF-8、文件被占用、npm 缺失）值得单独报给
/// 用户；而 save_config 是同步命令，不该在里面做这些慢操作。
///
/// 前端在 save_config **之前**调它，这样「本程序的设置」与「npm 的配置」两件事分开说清，
/// 且任何一边失败都不会把另一边悄悄带过去。
#[tauri::command]
pub async fn apply_npm_cache(dir: Option<String>) -> Result<String, String> {
    // 与其它路径字段一样：进命令行 / 进文件之前先过校验（空串 = 删除该行）
    let desired = config::validate_npm_cache_dir(dir.as_deref().unwrap_or(""))?;
    let outcome = config::apply_npm_cache(desired.as_deref())?;
    Ok(match outcome {
        config::NpmCacheOutcome::Unchanged(None) => i18n::t("cache_npmrc_unchanged_none").to_string(),
        config::NpmCacheOutcome::Unchanged(Some(v)) => {
            i18n::fmt("cache_npmrc_unchanged", &[&v])
        }
        config::NpmCacheOutcome::Written(v) => i18n::fmt("cache_npmrc_written", &[&v]),
        config::NpmCacheOutcome::Removed(v) => i18n::fmt("cache_npmrc_removed", &[&v]),
    })
}

/// 首选项用：读「npm 配置文件里的 cache / 实际生效的 cache」。
/// `async` 是因为它要 spawn npm 问两个值（与 detect_environment 同一处理方式：
/// 别把子进程等待放在主线程上）。
#[tauri::command]
pub async fn npm_cache_info(_app: AppHandle) -> NpmCacheInfo {
    let userconfig = detect::npm_userconfig_path();
    let user_value = userconfig
        .as_ref()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| config::npmrc_cache_value(&s))
        .unwrap_or_default();
    NpmCacheInfo {
        userconfig: userconfig
            .map(|p| p.to_string_lossy().to_string())
            .unwrap_or_default(),
        user_value,
        effective: detect::npm_effective_cache_dir(),
    }
}

// ---------- 包源（registry）对齐：程序只提示，点下去才改 ----------
//
// 为什么是按钮而不是开关（用户拍板的形态）：registry 决定**今后所有安装流量去哪**，
// 属于供应链敏感设置，而且它不是需要持续维护的状态 —— 每次保存都重写一遍，反而会跟
// 用户手动 `pnpm config set` 改的值打架。于是读（零风险）由设置页自动做，写必须点一次。

/// `registry_align_info` 的返回值：一行状态 + 两个按钮要不要出现所需的原料。
#[derive(Serialize, Clone)]
pub struct RegistryAlignReport {
    /// 比较用的目录（DSH 工作目录 = 家目录上一级）：提示里带上它，用户才知道在哪儿不一致
    pub cwd: String,
    /// 已按当前语言生成好的状态行（前端直接渲染，避免同一句话在两处维护两份文案）
    pub line: String,
    /// 对齐目标 = npm 在 cwd 下的生效值；空串 = 读不到（此时不显示对齐按钮）
    pub target: String,
    /// 两边是否已一致（一致时不需要对齐按钮）
    pub aligned: bool,
    /// 没有 pnpm 就没有「对齐 pnpm」这回事（DSH 装插件也要用它）
    pub pnpm_exists: bool,
    /// 有「对齐前的原值」记录才显示恢复按钮
    pub prev: String,
}

/// 首选项用：读「npm 与 pnpm 在 DSH 工作目录下各自生效的源」，给出状态行与按钮可见性。
/// `async` 是因为要 spawn 两个子进程问值（同 `npm_cache_info`：别把子进程等待放主线程）。
#[tauri::command]
pub async fn registry_align_info(app: AppHandle) -> RegistryAlignReport {
    let cfg = config::load(&app);
    let cwd = config::workspace_cwd(&cfg).unwrap_or_default();
    let pnpm_exists = detect::find_pnpm_cmd().is_some();
    let npm_reg = detect::npm_effective_registry(&cwd).unwrap_or_default();
    let pnpm_reg = if pnpm_exists {
        detect::pnpm_effective_registry(&cwd).unwrap_or_default()
    } else {
        String::new()
    };
    let prev = cfg.pnpm_registry_prev.trim().to_string();
    // 两边都读到了才算"一致"：读不到的一侧不能拿空串去比，否则会误判成不一致、
    // 亮出一个目标为空的按钮
    let aligned = !npm_reg.is_empty() && npm_reg.eq_ignore_ascii_case(&pnpm_reg);
    let line = if !pnpm_exists {
        i18n::t("reg_line_pnpm_missing").to_string()
    } else if npm_reg.is_empty() {
        i18n::fmt("reg_line_npm_unknown", &[&cwd])
    } else if pnpm_reg.is_empty() {
        i18n::fmt("reg_line_pnpm_unknown", &[&npm_reg, &cwd])
    } else if aligned {
        i18n::fmt("reg_line_ok", &[&npm_reg, &cwd])
    } else {
        i18n::fmt("reg_line_diff", &[&npm_reg, &pnpm_reg, &cwd])
    };
    RegistryAlignReport {
        cwd,
        line,
        target: npm_reg,
        aligned,
        pnpm_exists,
        prev,
    }
}

/// 把 pnpm 的源对齐到 npm 在 DSH 工作目录下生效的源（前端点按钮才调用）。
///
/// 写完必须**读回来核对**：pnpm 退出码 0 不等于「生效值变了」—— 项目级 `.npmrc` 与
/// `npm_config_registry` 环境变量仍可能压过它。核对不符就如实报错，绝不谎报成功
/// （同款纪律见 install_dir_token 那条：动作做完要核对落点，而不是看退出码）。
#[tauri::command]
pub async fn registry_align_apply(app: AppHandle) -> Result<String, String> {
    let cfg = config::load(&app);
    let cwd = config::workspace_cwd(&cfg)?;
    let npm_reg = detect::npm_effective_registry(&cwd)
        .ok_or_else(|| i18n::fmt("err_reg_npm_read", &[&cwd]))?;
    let target = config::validate_registry_url(&npm_reg)?;
    let pnpm = detect::find_pnpm_cmd()
        .ok_or_else(|| i18n::t("err_reg_pnpm_missing").to_string())?;
    let pnpm_s = pnpm.to_string_lossy().to_string();
    let prev = detect::pnpm_effective_registry(&cwd).unwrap_or_default();
    if prev.eq_ignore_ascii_case(&target) {
        return Ok(i18n::fmt("reg_unchanged", &[&target]));
    }
    let args = [
        "config".to_string(),
        "set".to_string(),
        "registry".to_string(),
        target.clone(),
    ];
    // cwd 传空（继承本进程）：真机实测 pnpm config set **无条件**写它自己的
    // %LOCALAPPDATA%\pnpm\config\auth.ini —— 在带 package.json 的项目目录里跑也一样，
    // 不会在项目里生成 .npmrc，所以工作目录不影响写到哪儿。
    // TODO(toolchain): 切到 toolchain::spawn（pnpm 的 config get/set，v1 保持原样）
    let (ok, out) = run_cmd_capture(&pnpm_s, &args, "", Duration::from_secs(60))?;
    if !ok {
        return Err(i18n::fmt("err_reg_apply", &[&output_tail(&out)]));
    }
    let after = detect::pnpm_effective_registry(&cwd).unwrap_or_default();
    if !after.eq_ignore_ascii_case(&target) {
        return Err(i18n::fmt("err_reg_verify", &[&target, &after]));
    }
    // 记原值供恢复按钮用：记不上不算对齐失败，但要说清「这次的恢复按钮用不了」
    let note = match config::set_pnpm_registry_prev(&app, &prev) {
        Ok(()) => String::new(),
        Err(e) => format!(" {}", i18n::fmt("reg_prev_lost", &[&e])),
    };
    Ok(format!(
        "{}{}",
        i18n::fmt("reg_aligned", &[&prev, &target]),
        note
    ))
}

/// 恢复 pnpm 的原源（前端点按钮才调用）：把记录的「对齐前的值」写回去，
/// 核对无误后**才**清掉记录 —— 清早了按钮就永久消失，用户想退也退不回去。
#[tauri::command]
pub async fn registry_restore(app: AppHandle) -> Result<String, String> {
    let cfg = config::load(&app);
    let prev = cfg.pnpm_registry_prev.trim().to_string();
    if prev.is_empty() {
        return Err(i18n::t("err_reg_prev_none").to_string());
    }
    let target = config::validate_registry_url(&prev)?;
    let cwd = config::workspace_cwd(&cfg)?;
    let pnpm = detect::find_pnpm_cmd()
        .ok_or_else(|| i18n::t("err_reg_pnpm_missing").to_string())?;
    let pnpm_s = pnpm.to_string_lossy().to_string();
    let cur = detect::pnpm_effective_registry(&cwd).unwrap_or_default();
    if cur.eq_ignore_ascii_case(&target) {
        // 已经是原值（用户手动改回去了之类）：顺手清记录，让恢复按钮消失
        let _ = config::set_pnpm_registry_prev(&app, "");
        return Ok(i18n::fmt("reg_unchanged", &[&target]));
    }
    let args = [
        "config".to_string(),
        "set".to_string(),
        "registry".to_string(),
        target.clone(),
    ];
    // TODO(toolchain): 切到 toolchain::spawn（pnpm 的 config get/set，v1 保持原样）
    let (ok, out) = run_cmd_capture(&pnpm_s, &args, "", Duration::from_secs(60))?;
    if !ok {
        return Err(i18n::fmt("err_reg_apply", &[&output_tail(&out)]));
    }
    let after = detect::pnpm_effective_registry(&cwd).unwrap_or_default();
    if !after.eq_ignore_ascii_case(&target) {
        return Err(i18n::fmt("err_reg_verify", &[&target, &after]));
    }
    // 清记录失败不改判「恢复成功」：按钮留着也无害（再点一次会走上面的"已是原值"分支）
    let _ = config::set_pnpm_registry_prev(&app, "");
    Ok(i18n::fmt("reg_restored", &[&target]))
}

/// `apply_dsh_home_env` 的返回值：一句话 + 「到底动没动」。
///
/// 为什么不是只给一句字符串：`toast` 是**单元素**的（后一条覆盖前一条），若每次保存
/// 都弹一句「无需改动」，既制造噪音、又会把紧随其后的「npm 缓存」提示盖掉。
/// 所以 `changed = false` 时前端只写日志、不弹 toast。
#[derive(Serialize, Clone)]
pub struct HomeEnvReport {
    /// 用户可读的一句话（未变更 / 已写入 / 已删除 / 保留了非本程序的值）
    pub message: String,
    /// 是否真的改了注册表
    pub changed: bool,
}

/// 用户环境变量 DSH_HOME 的**自动同步（首选项没有开关）**：家目录不是默认值 →
/// 保存后写进 `HKCU\Environment`，让**用户另外打开的终端**里的 `dsh` 也用同一个家目录；
/// 家目录改回默认值 → 按归属规则删值。返回一条**说清到底动没动**的消息，由前端直接提示。
///
/// 为什么单独一条命令、而不是并进 save_config：这一步会 spawn `reg.exe` 动用户环境，
/// 失败原因（注册表被策略锁定、权限不足）值得单独报给用户；而 save_config 是同步命令，
/// 不该在里面做子进程等待。前端在 save_config **之后**调它 —— 设置先落地，再谈环境，
/// 保存被校验拦下时一个字节都不该动。
///
/// 参数刻意用单词名（Tauri 的 snake/camel 转换在多词参数上最容易对不上键名）：
/// - `dir`  = 保存后的家目录（是否写入由 `config::is_default_home_dir` 当场判断）；
/// - `prev` = **本次保存之前**配置里的家目录（前端覆盖 config 前记下来）：改回默认值
///   时用它认领「上一次保存写进去的值」，否则"同一时刻既改家目录又回到默认"会把旧值
///   留在注册表里没人清。
///
/// 归属规则：只删指向本程序配置过的家目录的值，用户自己 setx 的别的值一律原样保留
/// （决策内核 detect::plan_home_env，边界用例见它的单测）。
/// 安全模式不受影响：它启动时用 `cmd.env("DSH_HOME", …)` 覆盖继承值，安全家目录
/// 还另由 USERPROFILE 推导（safe.rs），所以这里写入的值到不了安全实例上。
#[tauri::command]
pub async fn apply_dsh_home_env(
    app: AppHandle,
    dir: Option<String>,
    prev: Option<String>,
) -> Result<HomeEnvReport, String> {
    // 与其它路径字段一样：写进注册表之前先过同一套家目录校验（非法值直接拦下）
    let desired = match dir {
        Some(d) => {
            let v = config::validate_home_dir(&d)?;
            // 自动规则（取代早期那个勾选框）：默认家目录没什么可同步的 —— 它本来就是
            // 终端里 dsh 的回退目标，写进去只会把一句废话钉进注册表；于是转成"删值"，
            // 归属规则照旧：只删本程序写过的值
            if config::is_default_home_dir(&v) {
                None
            } else {
                Some(v)
            }
        }
        None => None,
    };
    // 「可由本程序删除」的家目录 = 保存后的当前值 + 保存前的旧值。
    // 旧值过不了校验时不报错 —— 它只用来比对，永远不会被写入。
    let cfg = config::load(&app);
    let mut owned: Vec<String> = Vec::new();
    if let Ok(o) = config::validate_home_dir(&cfg.dsh_home_dir) {
        owned.push(o);
    }
    if let Some(p) = prev.as_deref() {
        if let Ok(o) = config::validate_home_dir(p) {
            owned.push(o);
        }
    }
    let current = detect::user_env_raw(detect::HOME_ENV_NAME);
    // 单独取出计划再 match：`plan_home_env` 的入参借用了 desired / current，
    // 让借用在这一行就结束，后面的 match 可以自由地 move desired
    let plan = detect::plan_home_env(desired.as_deref(), current.as_deref(), &owned);
    let (message, changed) = match plan {
        detect::HomeEnvAction::Unchanged => (
            match desired {
                // desired=Some 时 Unchanged 只可能是「现值就是它」；desired=None 时只可能是
                // 「本来就没有这个值」—— 两种提示必须分开，否则用户不知道现在到底是什么
                Some(v) => i18n::fmt("home_env_unchanged", &[&v]),
                None => i18n::t("home_env_unset").to_string(),
            },
            false,
        ),
        detect::HomeEnvAction::Write(v) => {
            detect::set_user_env_value(detect::HOME_ENV_NAME, &v)
                .map_err(|e| i18n::fmt("err_home_env_write", &[&e]))?;
            // 与写用户 PATH 同一顺序：先落值再广播。广播失败也不用管 ——
            // 重新登录后照样生效（detect.rs 的 broadcast_env_change 不返回错误）
            detect::broadcast_env_change();
            (i18n::fmt("home_env_written", &[&v]), true)
        }
        detect::HomeEnvAction::Remove(v) => {
            detect::delete_user_env_value(detect::HOME_ENV_NAME)
                .map_err(|e| i18n::fmt("err_home_env_delete", &[&e]))?;
            detect::broadcast_env_change();
            (i18n::fmt("home_env_removed", &[&v]), true)
        }
        // 保留别人设的值：如实记进日志即可 —— 设置页那行小字本来就显示着它，
        // 每次保存都弹一次反而会盖住真正动了的那条提示
        detect::HomeEnvAction::KeepForeign(v) => (i18n::fmt("home_env_kept", &[&v]), false),
    };
    Ok(HomeEnvReport {
        message,
        changed,
    })
}

/// 首选项用：读用户环境变量 DSH_HOME 的**持久值**（`HKCU\Environment`；空串 = 没设置）。
///
/// 读注册表而不是本进程环境：本进程的环境块是启动时的快照，而且本程序启动 DSH 时还会
/// 显式覆盖它 —— 用户在设置页想看到的是「我自己新开的终端会拿到什么」。
#[tauri::command]
pub async fn dsh_home_env_info(_app: AppHandle) -> String {
    detect::user_env_raw(detect::HOME_ENV_NAME).unwrap_or_default()
}

/// 「DeepSeek OCR（付费第四引擎）」开关的状态（只读，零风险）。
///
/// 为什么开关只能写用户环境变量（2026-11-18 第五步-b）：桌面端**不 spawn 桥接进程**
/// （它只释放源码 + 查状态，见 py_bridge.rs 头注），桥接由 DSH 插件拉起并继承
/// 用户环境变量；首选项的 config.json 桥接读不到。所以「开启」= 往
/// `HKCU\Environment` 写 `DSH_DEEPSEEK_OCR=on`，「关闭（默认）」= 删除该值。
/// 环境变量在进程启动时冻结 —— **改完必须重启 DSH** 才被下一次 spawn 看到，
/// UI 与结果文案都必须如实说这一点。
#[derive(Clone, Serialize)]
pub struct DeepseekOcrReport {
    /// 持久值是否构成「启用」（与 Python 侧 enabled() 同词表：1/on/true/yes）
    pub enabled: bool,
    /// `HKCU\Environment` 里实际存在的值（空串 = 没设置；供状态行如实展示）
    pub raw_value: String,
    /// 凭据文件里是否配置了 `DEEPSEEK_API_KEY` —— **只判存在**，key 本身
    /// 绝不进这个结构（IPC / 日志 / env 都不出现明文）
    pub key_present: bool,
    /// 凭据文件的路径（状态行展示「在哪查的 key」用；路径本身不含秘密）
    pub cred_path: String,
    /// 当前进程树是否**已经**在用持久值：本 launcher 的 env 快照 == 注册表持久值。
    /// launcher 启动时冻结 env 快照 → 它 spawn 的 DSH → 插件在 DSH 里 spawn 桥接，
    /// 整条链拿到的都是这份快照。所以「快照 == 注册表」⇔「注册表里的值已被全链使用」：
    /// true 时文案说「已改为开/关」，false 时说「重启 DSH 后生效」（用户反馈 2026-11-18）。
    pub in_effect: bool,
}

/// 判定一个环境变量值是否构成「启用」—— 词表与 py-bridge
/// `deepseek_ocr_client.enabled()` 完全一致，两边漂移就会出现「UI 说开了、
/// 引擎说没开」的谜。
fn deepseek_env_enabled(raw: &str) -> bool {
    matches!(raw.trim().to_lowercase().as_str(), "1" | "on" | "true" | "yes")
}

/// 凭据文件里有没有 `DEEPSEEK_API_KEY`（非空、非注释）。只返回布尔与路径，
/// 读到的内容不外传 —— 与插件版 client.js 的 deepseekKeySource 同一纪律。
fn deepseek_key_present(app: &AppHandle) -> (bool, String) {
    let home = config::load(app).dsh_home_dir;
    let cred = std::path::Path::new(&home).join(".credentials.yaml");
    let present = std::fs::read_to_string(&cred)
        .map(|text| {
            text.lines().any(|l| {
                let l = l.trim();
                match l.strip_prefix("DEEPSEEK_API_KEY:") {
                    Some(rest) => {
                        let v = rest.trim();
                        !v.is_empty() && !v.starts_with('#')
                    }
                    None => false,
                }
            })
        })
        .unwrap_or(false);
    (present, cred.display().to_string())
}

#[tauri::command]
pub async fn deepseek_ocr_info(app: AppHandle) -> DeepseekOcrReport {
    let raw = detect::user_env_raw(detect::DEEPSEEK_ENV_NAME).unwrap_or_default();
    let (key_present, cred_path) = deepseek_key_present(&app);
    // 本进程 env 快照（launcher 启动时冻结，DSH 与桥接都从它继承）与注册表持久值
    // 一致 → 全链已在用这个值；不一致 → 还欠一次重启。大小写/空白差异按
    // 词表归一前先去空白小写比对 —— 「1」和「on」都算启用但值不同，
    // 这种罕见漂移宁可显示「重启后生效」也不谎称已生效。
    let proc_raw = std::env::var(detect::DEEPSEEK_ENV_NAME).unwrap_or_default();
    let in_effect = proc_raw.trim().to_lowercase() == raw.trim().to_lowercase();
    DeepseekOcrReport {
        enabled: deepseek_env_enabled(&raw),
        raw_value: raw,
        key_present,
        cred_path,
        in_effect,
    }
}

/// 「启用 / 关闭 DeepSeek OCR」按钮：写或删 `HKCU\Environment\DSH_DEEPSEEK_OCR`
/// （复用 detect.rs 的三件套 + WM_SETTINGCHANGE 广播，与 DSH_HOME 自动同步同一条路）。
/// 只动这一个值；返回一句 i18n 结果文案（含「重启 DSH 后生效」——必现，不是可选提示）。
#[tauri::command]
pub async fn deepseek_ocr_set(app: AppHandle, enabled: bool) -> Result<String, String> {
    let current = detect::user_env_raw(detect::DEEPSEEK_ENV_NAME).unwrap_or_default();
    if enabled {
        if deepseek_env_enabled(&current) {
            return Ok(i18n::t("deepseek_ocr_unchanged").to_string());
        }
        detect::set_user_env_value(detect::DEEPSEEK_ENV_NAME, "on")
            .map_err(|e| i18n::fmt("err_deepseek_env_write", &[&e]))?;
        detect::broadcast_env_change();
        return Ok(i18n::t("deepseek_ocr_written").to_string());
    }
    if current.trim().is_empty() {
        return Ok(i18n::t("deepseek_ocr_unset").to_string());
    }
    detect::delete_user_env_value(detect::DEEPSEEK_ENV_NAME)
        .map_err(|e| i18n::fmt("err_deepseek_env_delete", &[&e]))?;
    detect::broadcast_env_change();
    Ok(i18n::t("deepseek_ocr_removed").to_string())
}

/// 首选项「npm 全局目录」那一行的状态（只读，零风险）。
///
/// 真机故障（2026-10-06）：用户的 `~/.npmrc` 里写着 `prefix=D:\Programs\npm`、dsh 也装在那里，
/// 但该目录**不在 PATH 里** —— 于是终端里敲 `dsh` 报「不是内部或外部命令」，只能用绝对路径
/// 启动。程序侧同样认不出（那条线索已单独修：detect::npm_global_bin_dirs 现在会问 npm）。
/// 这一块把「全局目录在哪、在不在 PATH 里」显示出来，并给一个按钮把它加进用户 PATH。
#[derive(Clone, Serialize)]
pub struct NpmPathReport {
    /// npm 自己解析出的全局目录（空 = 问不到 npm）
    pub dir: String,
    /// 该目录是不是已经在本进程/注册表的 PATH 里（true = 终端里能用 `dsh` / `pnpm`）
    pub in_path: bool,
    /// 该目录是否真的存在（存在 = 里面确实装着全局命令）
    pub exists: bool,
}

#[tauri::command]
pub async fn npm_path_status(_app: AppHandle) -> NpmPathReport {
    let dir = detect::default_npm_prefix();
    // in_path 用**注册表真值**判断路径包含关系：本进程的环境块是启动快照，而用户关心的
    // 是「我新开的终端能不能敲 dsh」。不用 where：那要经过 PATH 快照，正是我们要绕开的东西。
    let in_path = if dir.is_empty() {
        false
    } else {
        detect::user_path_contains(Path::new(&dir.trim_end_matches(['\\', '/'])))
    };
    NpmPathReport {
        exists: !dir.is_empty() && Path::new(&dir).is_dir(),
        dir,
        in_path,
    }
}

/// 把 npm 的全局目录加进**用户** PATH（首选项里点按钮才走这里，绝不自动改）。
///
/// 为什么要用户点一下：写 PATH 是用户级持久改动，本程序只在**自己装的**目录上自动做过
/// （引导安装那一步）。而这一块面对的是「用户自己配了 prefix」的机器 —— 那种情况下
/// 由用户明确点一次更合适，也符合本程序「只提示、不擅自改环境」的既有分工。
#[tauri::command]
pub async fn apply_npm_path(app: AppHandle) -> Result<HomeEnvReport, String> {
    if crate::safe::is_active(&app) {
        return Err(i18n::t("err_safe_active_op").to_string());
    }
    let dir = detect::default_npm_prefix();
    if dir.trim().is_empty() {
        return Err(i18n::t("err_npm_path_unknown").to_string());
    }
    if !Path::new(&dir).is_dir() {
        return Err(i18n::fmt("err_npm_path_missing", &[&dir]));
    }
    let added = detect::append_to_user_path(Path::new(&dir))
        .map_err(|e| i18n::fmt("err_npm_path_write", &[&dir, &e]))?;
    let message = if added {
        i18n::fmt("npm_path_added", &[&dir])
    } else {
        i18n::fmt("npm_path_already", &[&dir])
    };
    Ok(HomeEnvReport { message, changed: added })
}

#[tauri::command]
pub fn save_config(app: AppHandle, config: Config) -> Result<ConfigReport, String> {
    // 端口必须是 1~65535 的数字（要求一.5）
    if !(1..=65535).contains(&config.port) {
        return Err(i18n::t("err_port_invalid").to_string());
    }
    if config.dsh_home_dir.trim().is_empty() {
        return Err(i18n::t("err_home_empty").to_string());
    }
    // 这两个字段最终会拼成子进程的命令行，在保存入口就把 cmd 元字符挡掉，
    // 用户能立刻在设置页看到原因（使用点还有第二道校验，手改的配置文件绕不过去）。
    // 更新命令本身不再有可配置字段：它固定由 package_name + 页面上选定的
    // dist-tag（latest / next）拼成 `install -g <包名>@<标签>`，见 update_dsh。
    validate_arg_field("extra_args", &config.extra_args)?;
    validate_arg_field("package_name", &config.package_name)?;
    validate_program_path(&config.dsh_path)?;
    validate_program_path(&config.npm_path)?;
    // 路径策略（MEDIUM-3）：绝对路径 / 非 UNC / 无 `..` / 不落系统目录与临时目录 /
    // 扩展名白名单。保存入口刻意**不要求文件已存在**（允许先填路径后装程序），
    // 存在性由执行点的 validate_program_file 把关。
    // 顺手把规范化后的路径落盘：磁盘上留的就是安全形态，也避免同一路径多种写法。
    let mut config = config;
    // npm / dsh 的**程序路径不再有设置页字段**（用户不该改动它们，见 index.html）：
    // 前端回传的是内存里那份，可能带着「新装机器还没检测到」的空值。先按本机环境补一次
    // —— 与加载时同一条 autofill_from_detection；补完仍为空就**不再拦保存**（原来那句
    // err_paths_empty 会把没有 npm / DSH 的机器卡死在设置页上，而界面上已经没有地方能改它）。
    // 空值在每个使用点都有自己的明确报错：启动 → err_dsh_missing，更新 → err_no_npm_update。
    config::autofill_from_detection(&mut config);
    config.dsh_home_dir = config::validate_home_dir(&config.dsh_home_dir)?;
    if !config.dsh_path.trim().is_empty() {
        config.dsh_path = config::validate_program_shape("dsh_path", &config.dsh_path)?;
    }
    if !config.npm_path.trim().is_empty() {
        config.npm_path = config::validate_program_shape("npm_path", &config.npm_path)?;
    }
    // npm 缓存位置（首选项）：空 = 不设置；非空则规范化后落盘。与其它路径字段同一套
    // 「保存时校验 + 每次使用点再校验」—— 这里拒掉，就不会出现「设置页存了个非法值，
    // 保存后才在写 npm 配置文件那一步炸」。
    config.npm_cache_dir = config::validate_npm_cache_dir(&config.npm_cache_dir)?.unwrap_or_default();
    // 外观只认 light / dark / system（非法值归一为 system，与前端下拉框互为防线）
    config.appearance = config::normalize_appearance(&config.appearance).to_string();
    // 启动等待页背景音乐：路径形状 + 扩展名白名单（空 = 内置曲），
    // 音量收敛到 0~100。两处都手改 config.json 也绕不过去 —— 与上面那些路径字段同一套防线。
    config.startup_music_path = config::validate_music_path(&config.startup_music_path)?;
    config.startup_music_volume = config::clamp_music_volume(config.startup_music_volume);
    // 安全模式修复验证等待：0 = 关闭验证提示；其余收敛到 5~3600 秒（与就绪超时同一刻度）
    config.safe_verify_secs = if config.safe_verify_secs == 0 {
        0
    } else {
        config.safe_verify_secs.clamp(5, 3600)
    };
    let old_cfg = config::load(&app);
    let old_lang = old_cfg.language;
    let old_appearance = old_cfg.appearance;
    // 「Node 版本过低」的确认记忆不是设置页字段：前端整体提交配置时不会带上它
    // （老版本前端更是完全不知道这个键），这里显式沿用磁盘上已有的值，
    // 避免用户点一次「保存」就把自己的确认记录清掉、下次启动又被拦。
    if config.node_min_ack.trim().is_empty() && !old_cfg.node_min_ack.trim().is_empty() {
        config.node_min_ack = old_cfg.node_min_ack.clone();
    }
    // 同理：最近加载地址（密文）也是运行时记忆、不是设置页字段。前端拼 cfg 时不带它，
    // 不显式沿用的话，用户点一次「保存」就把这条记录清空了（表现为下次「连接现有服务」
    // 又回到裸地址、可能撞一次 401）。沿用磁盘上的密文，绝不在这里重新加密明文。
    if config.last_url_enc.trim().is_empty() && !old_cfg.last_url_enc.trim().is_empty() {
        config.last_url_enc = old_cfg.last_url_enc.clone();
    }
    // 工具栏模式：空值（老版本前端不认识这个键）沿用磁盘上的值，其余只认 pinned / auto，
    // 非法值归一为 pinned —— 与上面两个键同样的「缺字段就别动它」策略
    let requested_mode = if config.toolbar_mode.trim().is_empty() {
        old_cfg.toolbar_mode.clone()
    } else {
        config.toolbar_mode.clone()
    };
    config.toolbar_mode = config::normalize_toolbar_mode(&requested_mode).to_string();
    // 卸载 DSH 时要用的两份记忆（`~/.npmrc` 那行 prefix= 写之前的值 / 那行是不是我们写的）：
    // 同样不是设置页字段，老版本前端根本不认识它们 —— 而它们一旦丢失，卸载就只能走保守路径
    // （保留那一行），用户拿到的就不是「删干净」。所以缺字段时沿用磁盘上的值：
    //   - prev：空串 = 不知道原值（沿用磁盘值即可，两边都是「不知道」时不写回也无所谓）
    //   - claimed：只在「磁盘上已经是 true」时才保留，绝不把 false 提升成 true
    //     （claimed 一旦被误置为 true，卸载就可能去删用户自己 `npm config set prefix` 写的那一行）
    if config.npm_prefix_prev.trim().is_empty() && !old_cfg.npm_prefix_prev.trim().is_empty() {
        config.npm_prefix_prev = old_cfg.npm_prefix_prev.clone();
    }
    if old_cfg.npm_prefix_claimed {
        config.npm_prefix_claimed = true;
    }
    // Python 桥接的 pending 标记：同样不是设置页字段（老版本前端根本不认识它）。
    // 缺字段时沿用磁盘上的值 —— 否则用户点一次「保存首选项」，「等重启后激活」
    // 的标记就被抹掉，桥接永远停在未注册（真机教训见 Config::python_bridge_pending 注释）。
    if config.python_bridge_pending.trim().is_empty()
        && !old_cfg.python_bridge_pending.trim().is_empty()
    {
        config.python_bridge_pending = old_cfg.python_bridge_pending.clone();
    }
    // OnlyOffice 桥接的三个运行时记忆字段：同样不是设置页字段，缺了沿用磁盘值。
    // （office_install_dir / office_docserver_url 由安装流程写、卸载流程清；
    // 两个 u16 端口字段有 serde default 兜底，前端漏传也不会归零，不需要守卫。）
    if config.office_bridge_pending.trim().is_empty()
        && !old_cfg.office_bridge_pending.trim().is_empty()
    {
        config.office_bridge_pending = old_cfg.office_bridge_pending.clone();
    }
    if config.office_install_dir.trim().is_empty() && !old_cfg.office_install_dir.trim().is_empty()
    {
        config.office_install_dir = old_cfg.office_install_dir.clone();
    }
    if config.office_docserver_url.trim().is_empty()
        && !old_cfg.office_docserver_url.trim().is_empty()
    {
        config.office_docserver_url = old_cfg.office_docserver_url.clone();
    }
    // 「记忆，技能与工具」的待注册标记：同样不是设置页字段（前端提交的那份 Config
    // 里根本没有它），缺了必须沿用磁盘值 —— 否则用户点一次「保存首选项」，
    // 「等下次进入 DSH 再注册」的标记就被抹掉（真机教训见 Config::mst_pending 注释）。
    if config.mst_pending.trim().is_empty() && !old_cfg.mst_pending.trim().is_empty() {
        config.mst_pending = old_cfg.mst_pending.clone();
    }
    // 「能力 pending 的目标 profile」：同样不是设置页字段（前端提交的 Config 里不带它），
    // 缺了必须沿用磁盘值 —— 否则用户点一次「保存首选项」，目标记录就被抹掉，
    // 安装时留下的 pending 会退回「谁启动谁消费」的旧行为（§2.1b）。
    if config.bridges_pending_profile.trim().is_empty()
        && !old_cfg.bridges_pending_profile.trim().is_empty()
    {
        config.bridges_pending_profile = old_cfg.bridges_pending_profile.clone();
    }
    // Profile 不是设置页字段（P3 之前前端提交的 Config 里根本没有它）。
    //
    // **无条件**取磁盘值，不能写成"缺字段时才沿用"：`Config` 上的
    // `#[serde(default)]` 是**容器级**的，缺 `profile` 键时填的是 `Config::default()`
    // 里的 `"web"`，不是空串（见单测 missing_profile_key_deserializes_to_web_not_empty）。
    // 按空串判断的守卫因此永远不触发，前端每保存一次就把手改的 profile 静默抹回 web
    // —— 这条在真机上踩过：手改 devdemo、切语言保存、再看配置已经是 web。
    //
    // 代价：P3 接设置页时不能走 `save_config` 改 profile，要单独写一条命令。
    // 本来也该如此 —— 切 profile 需要重启 DSH，和普通设置不是一类操作。
    config.profile = old_cfg.profile.clone();
    config::save(&app, &config)?;
    // 固定显示模式下「收起」没有意义：顺手清掉，免得前端漏同步时内容区仍按 0 偏移
    if config.toolbar_mode != "auto" {
        force_toolbar_shown(&app);
    }

    // 语言切换即时生效：本会话后续的 launcher 日志、托盘菜单文字（前端自行切换界面文案）。
    // DSH 自身界面语言通过 cordis.patch.yml（旧版 settings.yaml 一并写出）联动，需 DSH 重启后变化。
    i18n::set_lang(&config.language);
    crate::rebuild_tray(&app);
    // 安全模式激活时窗口标题带本地化前缀（[安全模式] / [Safe Mode]），语言切换后同步刷新
    crate::safe::refresh_title_if_active(&app);
    // 同步 DSH 的偏好 → locale.preference（profile 的 cordis.patch.yml；旧版 settings.yaml 一并写出）
    match config::sync_dsh_locale(&config.dsh_home_dir, &config::active_profile(&config.profile), &config.language) {
        Ok(()) => emit_log(
            &app,
            "launcher",
            i18n::fmt("log_locale_synced", &[&config.language]),
        ),
        Err(e) => emit_log(
            &app,
            "launcher",
            i18n::fmt("err_locale_sync_fail", &[&e]),
        ),
    }
    // 同步 DSH 的偏好 → ui-theme.preference（cordis.patch.yml；旧版 settings.yaml 一并写出）。
    // 旧版 DSH 的 settings-file 提供器监视文件、已打开的页面实时换肤；新版 DSH（0.2.x）
    // 在启动时解析补丁层、没有文件监视器，主题在其下次启动后生效（语言两条路径都需重启）。
    match config::sync_dsh_theme(&config.dsh_home_dir, &config::active_profile(&config.profile), &config.appearance) {
        Ok(()) => emit_log(
            &app,
            "launcher",
            i18n::fmt("log_theme_synced", &[&config.appearance]),
        ),
        Err(e) => emit_log(
            &app,
            "launcher",
            i18n::fmt("err_theme_sync_fail", &[&e]),
        ),
    }
    // 原生标题栏（系统窗口边框深浅）同样跟随外观；system → 不强制、随系统。
    crate::apply_window_theme(&app, &config.appearance);
    if old_appearance != config.appearance {
        emit_log(
            &app,
            "launcher",
            i18n::fmt("log_appearance_changed", &[&config.appearance]),
        );
    }
    if old_lang != config.language {
        emit_log(
            &app,
            "launcher",
            i18n::fmt("log_lang_changed", &[&config.language]),
        );
    }

    let report = get_config(app.clone());
    emit_log(
        &app,
        "launcher",
        i18n::fmt("log_config_saved", &[&report.config_path]),
    );
    Ok(report)
}

#[tauri::command]
pub fn get_status(app: AppHandle) -> StatusEvent {
    let state = app.state::<AppState>();
    let cfg = config::load(&app);
    let status = state.status.lock().unwrap().clone();
    let pid = *state.pid.lock().unwrap();
    // 与 set_status 同一套覆盖：安全模式激活时 pid/port 指安全实例
    let (safe_mode, port, pid) = crate::safe::overlay_status(&app, cfg.port, pid);
    StatusEvent {
        status,
        pid,
        port,
        message: None,
        safe_mode,
    }
}

#[tauri::command]
pub async fn start_dsh(app: AppHandle) -> Result<(), String> {
    start_internal(&app)
}

#[tauri::command]
pub async fn stop_dsh(app: AppHandle) -> Result<(), String> {
    // 安全模式期间「停止」只应通过「退出安全模式」触发（停止安全实例并重启日常）
    if crate::safe::is_active(&app) {
        return Err(i18n::t("err_safe_active_op").to_string());
    }
    let st = current_status(&app);
    if st == "running-external" {
        // 外部进程不由本程序管理，只解除连接状态并收起页面
        destroy_dsh_webview(&app);
        set_status(&app, "idle", None);
        emit_log(&app, "launcher", i18n::t("log_disconnected_external").to_string());
        return Ok(());
    }
    stop_internal(&app)
}

/// 「重启」的返回：`restarted = false` 表示**没有重启**，`blocked_tasks` 是当时仍在
/// 运行的任务数 —— 前端据此弹确认框，用户确认后再带 `force: true` 重调本命令。
///
/// 为什么用结构化结果而不是 `Err(String)`：前端不该去猜错误文案（中英两套一改就断），
/// 而「有任务在跑」不是失败，是**等人决定**的中间态。
#[derive(Serialize)]
pub struct RestartReport {
    pub restarted: bool,
    pub blocked_tasks: usize,
}

#[tauri::command]
pub async fn restart_dsh(app: AppHandle, force: Option<bool>) -> Result<RestartReport, String> {
    if crate::safe::is_active(&app) {
        return Err(i18n::t("err_safe_active_op").to_string());
    }
    let st = current_status(&app);
    if st != "running" && st != "running-external" {
        return Err(i18n::t("err_restart_not_running").to_string());
    }

    // 守卫：有活跃任务、且用户还没在确认框里点头 → 一个进程都不动，把任务数交回前端。
    // 探针沿用退出闸那套（shell 长任务 + DSH 会话切片），语义也一致：
    //   · 只有我们自己启动的 DSH（status == running）才探会话；running-external 时
    //     探针短路、切片清空 → 不拦（那个进程本来就不归我们杀）
    //   · 探针不可用时不清切片（保留上一轮的判断）—— 宁可多问一次，也不静默腰斩
    // `force: true` 直接放行：用户已经看过清单并确认过。
    // 参数名刻意用单词 `force`：多词名（forceRestart）会被 Tauri 的
    // camelCase/snake_case 转换绕晕，Option<bool> 在键名对不上时静默变成 None。
    if !force.unwrap_or(false) {
        let tasks = crate::exit_guard::get_active_tasks(app.clone());
        if !tasks.is_empty() {
            let n = tasks.len();
            log_launcher(&app, &i18n::fmt("log_restart_blocked", &[&n]));
            return Ok(RestartReport {
                restarted: false,
                blocked_tasks: n,
            });
        }
    }

    // 先校验、后停进程：参数非法时必须在**动任何进程之前**就返回。
    // （P1 实测：校验原本在 start_internal 里，于是 extra_args 非法时用户看到的是
    //  「DSH 已被停掉 + 一条报错」，而不是「拒绝重启、原样运行」。）
    // launch_args_for 是纯函数，这里只是提前跑一次；真正 spawn 时 start_internal 会再跑一遍。
    let cfg = config::load(&app);
    let profile = config::active_profile(&cfg.profile);
    launch_args_for(&profile, cfg.port, &cfg.extra_args)?;

    if st == "running-external" {
        destroy_dsh_webview(&app);
        set_status(&app, "idle", None);
    } else {
        stop_internal(&app)?;
    }
    std::thread::sleep(Duration::from_millis(400));
    // 到这里已经**真的**重启了：start_internal 返回 Ok 表示新进程已 spawn
    // （就绪与否由它内部的通知线程继续跟进，与今天的语义一致）。
    start_internal(&app)?;
    Ok(RestartReport {
        restarted: true,
        blocked_tasks: 0,
    })
}

/// 端口被占用时：连接到现有服务（不接管、不停止该进程）
#[tauri::command]
pub async fn connect_existing(app: AppHandle) -> Result<(), String> {
    if crate::safe::is_active(&app) {
        return Err(i18n::t("err_safe_active_op").to_string());
    }
    let cfg = config::load(&app);
    if !port_in_use(cfg.port) {
        return Err(i18n::fmt("err_connect_no_listener", &[&cfg.port]));
    }
    emit_log(
        &app,
        "launcher",
        i18n::fmt("log_connect_existing", &[&cfg.port]),
    );
    set_status(&app, "running-external", None);
    // 复用上次记录的完整地址（可能带会话令牌）；没有则按配置端口加载裸地址
    let remembered = remembered_url_for(&app, cfg.port);
    if remembered.is_some() {
        emit_log(&app, "launcher", i18n::fmt("log_using_last_url", &[]));
    }
    open_dsh_webview(&app, &remembered.unwrap_or_else(|| local_url(cfg.port)));
    Ok(())
}

/// 解析 `npm view <pkg> dist-tags` 的输出，取出 latest / next 两个标签的版本号。
///
/// npm 在这里打印的是 Node `util.inspect` 形态，**不是 JSON**，所以不能交给 JSON 解析器：
/// 单行时是 `{ latest: '0.1.0', next: '0.2.0-rc.1' }`，标签一多就会折成多行：
///
/// ```text
/// {
///   alpha: '0.2.0-alpha.1',
///   latest: '0.1.0',
///   next: '0.2.0-rc.1'
/// }
/// ```
///
/// 于是按 `,` `{` `}` 切成片段，每片段取 `key: 'value'`（键也可能被引号包住，
/// 那种形态就是标准 JSON）；只认 latest / next 两个键，其余频道忽略。
/// 值要求「非空、不含空白、不太长」，避免把 npm 顺带打到 stderr 的告警文字当成版本号。
fn parse_dist_tags(raw: &str) -> (Option<String>, Option<String>) {
    let mut latest: Option<String> = None;
    let mut next: Option<String> = None;
    let unquote = |s: &str| -> String {
        s.trim().trim_matches(|c| c == '\'' || c == '"').trim().to_string()
    };
    for chunk in raw.split(|c| c == ',' || c == '{' || c == '}') {
        let Some((k, v)) = chunk.split_once(':') else {
            continue;
        };
        let key = unquote(k);
        let val = unquote(v);
        if val.is_empty() || val.len() >= 64 || val.chars().any(char::is_whitespace) {
            continue;
        }
        if key.eq_ignore_ascii_case("latest") {
            if latest.is_none() {
                latest = Some(val);
            }
        } else if key.eq_ignore_ascii_case("next") {
            if next.is_none() {
                next = Some(val);
            }
        }
    }
    (latest, next)
}

/// 版本检测：本地依次尝试 --version / -v / -V；远端用 `npm view <pkg> dist-tags`
/// 一次拿齐 latest（稳定频道）与 next（预览频道，比 latest 更新）。
#[tauri::command]
pub async fn check_versions(app: AppHandle) -> Result<VersionInfo, String> {
    let cfg = config::load(&app);
    // package_name 会作为参数交给 `npm view`：先挡掉任何 cmd 元字符（宁可报错也不执行）
    validate_arg_field("package_name", &cfg.package_name)?;
    let cwd = config::workspace_cwd(&cfg)?;
    let mut info = VersionInfo {
        local: None,
        latest: None,
        next: None,
        error: None,
    };

    // 执行前先过同一套路径策略（绝对 / 非 UNC / 无 `..` / 扩展名白名单 / 不在临时目录）。
    // 这里刻意不硬失败：版本检测是只读功能，路径非法时走原有的「未安装」提示分支，
    // 让本地版本仍能在只有一项坏掉时显示出来。
    let dsh_prog = config::validate_program_file("dsh_path", &cfg.dsh_path).ok();
    if let Some(dsh_prog) = dsh_prog {
        for flag in ["--version", "-v", "-V"] {
            match run_cmd_capture(
                &dsh_prog,
                &[flag.to_string()],
                &cwd,
                Duration::from_secs(20),
            ) {
                Ok((true, out)) => {
                    let v = out
                        .lines()
                        .map(str::trim)
                        .find(|l| !l.is_empty())
                        .map(str::to_string);
                    if let Some(v) = v {
                        info.local = Some(v);
                        break;
                    }
                }
                _ => continue,
            }
        }
        if info.local.is_none() {
            info.error = Some(i18n::t("err_ver_flags").to_string());
        }
    } else {
        info.error = Some(i18n::fmt("err_ver_no_dsh", &[&cfg.dsh_path]));
    }

    let npm_prog = config::validate_program_file("npm_path", &cfg.npm_path).ok();
    if let Some(npm_prog) = npm_prog {
        // 版本查询也走用户设置的缓存位置：这样「缓存别落在 C 盘」对**所有**由本程序
        // 派生的 npm 都成立（同一条命令，不多不少）
        let mut view_args: Vec<String> = vec![
            "view".to_string(),
            cfg.package_name.clone(),
            "dist-tags".to_string(),
        ];
        if let Some(c) = npm_cache_for_use(&cfg) {
            view_args.push("--cache".to_string());
            view_args.push(c);
        }
        // TODO(toolchain): 切到 toolchain::spawn（查 dist-tags，v1 保持原样）
        match run_cmd_capture(&npm_prog, &view_args, &cwd, Duration::from_secs(60)) {
            Ok((true, out)) => {
                let (latest, next) = parse_dist_tags(&out);
                if latest.is_some() || next.is_some() {
                    info.latest = latest;
                    info.next = next;
                } else {
                    // 一个标签都没解析出来：多半是这个 npm 版本改了输出形态。
                    // 退一步把整段输出当 latest 版本号（老形态本来就是单个版本号串）；
                    // 连单个 token 都不像的（空白 / 带空格 / 超长）就报解析失败，不硬猜。
                    let v = out.trim();
                    if !v.is_empty() && v.len() < 64 && !v.chars().any(char::is_whitespace) {
                        info.latest = Some(v.trim_matches(|c| c == '\'' || c == '"').to_string());
                    } else {
                        let e = i18n::fmt("err_ver_parse", &[&cfg.package_name, &v]);
                        info.error = Some(join_err(info.error, &e));
                    }
                }
            }
            Ok((false, out)) => {
                let e = i18n::fmt("err_view_fail", &[&out.trim()]);
                info.error = Some(join_err(info.error, &e));
            }
            Err(e) => {
                info.error = Some(join_err(info.error, &e));
            }
        }
    } else {
        let e = i18n::fmt("err_no_npm_view", &[&cfg.npm_path]);
        info.error = Some(join_err(info.error, &e));
    }

    Ok(info)
}

fn join_err(a: Option<String>, b: &str) -> String {
    let sep = if i18n::is_en() { "; " } else { "；" };
    match a {
        Some(x) => format!("{}{}{}", x, sep, b),
        None => b.to_string(),
    }
}

/// 检测全局安装的 DSH 包名（npm list -g --depth=0）
#[tauri::command]
pub async fn detect_npm_package(app: AppHandle) -> Result<String, String> {
    let cfg = config::load(&app);
    // 路径策略 + 存在性（文件确实在、但被策略拦下时报策略原因；文件本身不在时
    // 沿用原来那句「去设置里配 npm 路径」，更好操作）
    let npm_prog = match config::validate_program_file("npm_path", &cfg.npm_path) {
        Ok(p) => p,
        Err(e) => {
            if Path::new(&cfg.npm_path).is_file() {
                return Err(e);
            }
            return Err(i18n::fmt("err_no_npm_detect", &[&cfg.npm_path]));
        }
    };
    let cwd = config::workspace_cwd(&cfg)?;
    // 全局包列表要落在**DSH 实际所在的那个全局目录**上：自定义安装位置时，
    // 默认目录里根本没有这个包，列表会给出「没发现 dsh 相关包」这种误导性结论。
    let mut list_args: Vec<String> = vec![
        "list".to_string(),
        "-g".to_string(),
        "--depth=0".to_string(),
    ];
    if let Some(d) = npm_prefix_from_dsh_path(&cfg) {
        list_args.push("--prefix".to_string());
        list_args.push(d);
    }
    if let Some(c) = npm_cache_for_use(&cfg) {
        list_args.push("--cache".to_string());
        list_args.push(c);
    }
    // TODO(toolchain): 切到 toolchain::spawn（全局包列表，v1 保持原样）
    let (ok, out) = run_cmd_capture(&npm_prog, &list_args, &cwd, Duration::from_secs(60))?;
    let text = out.trim().to_string();
    let mut found: Vec<String> = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        if l.contains("dsh") && (l.contains("--") || l.starts_with("├") || l.starts_with("└")) {
            found.push(l.to_string());
        }
    }
    if ok {
        if found.is_empty() {
            Ok(i18n::fmt("log_pkg_none", &[&text]))
        } else {
            Ok(i18n::fmt("log_pkg_found", &[&found.join("\n"), &text]))
        }
    } else {
        Ok(i18n::fmt("err_pkg_list_fail", &[&text]))
    }
}

/// 更新 / 换频道安装 DSH：先停止本程序启动的 DSH → 执行 npm install -g <pkg>@<tag>
/// → 实时转发输出 → 按退出码报告结果。
///
/// `tag` 是页面上选定的 npm dist-tag，只接受 `latest` / `next` 两个值。
/// 之所以是白名单而不是配置项：它会被拼进 npm 的命令行，交给调用方自由发挥
/// 就等于把「选频道」变成「注入任意参数」的入口。
/// 两个方向都允许（升级或退回稳定版），因此不做任何版本高低判断。
#[tauri::command]
pub async fn update_dsh(
    app: AppHandle,
    tag: String,
    // 用户点「换源重试」时填的 npm 源；`None`/空 = 用 `.npmrc` 里那个（默认路径）。
    // 只影响**这一次**安装，绝不写进任何配置文件（理由见 dsh_install_args 的注释）。
    // 参数名刻意用单词 `registry`：多词名会被 Tauri 的 camelCase/snake_case 转换绕晕。
    registry: Option<String>,
) -> Result<(), String> {
    // 更新流程内部会走「停止日常实例 → npm → 重启日常」的完整状态机；
    // 安全模式期间状态机归安全实例所有，必须先退出安全模式再更新
    if crate::safe::is_active(&app) {
        return Err(i18n::t("err_safe_active_op").to_string());
    }
    let tag = tag.trim().to_ascii_lowercase();
    if tag != "latest" && tag != "next" {
        return Err(i18n::t("err_update_bad_tag").to_string());
    }

    // 用户填的源**在使用点再校验一次**（与其它路径字段同一条原则）：
    // 它会被拼进 npm 命令行，非法值不能进。空串 = 没填 = 不传 --registry。
    let registry_arg: Option<String> = match registry.as_deref().map(str::trim) {
        None | Some("") => None,
        Some(v) => match config::validate_registry_url(v) {
            Ok(ok) => Some(ok),
            Err(e) => return Err(e),
        },
    };

    let state = app.state::<AppState>();
    if state.updating.swap(true, Ordering::SeqCst) {
        return Err(i18n::t("err_update_busy").to_string());
    }

    let cfg = config::load(&app);
    if !Path::new(&cfg.npm_path).is_file() {
        state.updating.store(false, Ordering::SeqCst);
        let msg = i18n::fmt("err_no_npm_update", &[&cfg.npm_path]);
        set_status(&app, "error", Some(msg.clone()));
        return Err(msg);
    }

    // 执行目标本身也要过策略（绝对 / 非 UNC / 无 `..` / 扩展名白名单 / 不在临时目录）。
    // 上面的 is_file 已经确认文件在，所以这里失败一定是策略拦下，直接报原因。
    let npm_prog = match config::validate_program_file("npm_path", &cfg.npm_path) {
        Ok(p) => p,
        Err(e) => {
            state.updating.store(false, Ordering::SeqCst);
            set_status(&app, "error", Some(e.clone()));
            return Err(e);
        }
    };

    // 先校验将拼进 npm 命令行的参数：避免非法配置已经把 DSH 停掉了才报错
    if let Err(e) = validate_arg_field("package_name", &cfg.package_name) {
        state.updating.store(false, Ordering::SeqCst);
        set_status(&app, "error", Some(e.clone()));
        return Err(e);
    }

    // 停止本程序启动的 DSH（外部进程模式不动）
    let st = current_status(&app);
    if st == "running" || st == "starting" {
        let _ = stop_internal(&app);
    } else if st == "running-external" {
        destroy_dsh_webview(&app);
        set_status(&app, "idle", None);
    }

    set_status(&app, "updating", None);
    // 无论升级还是退回，配置格式的兼容性都可能变化：先把备份提醒写进日志
    // （页面上的确认框里已经写过一次，这里落盘留痕）
    emit_log(
        &app,
        "update",
        i18n::fmt("log_update_backup_remind", &[&cfg.dsh_home_dir]),
    );
    // 注意：workspace_cwd 现在会做路径策略校验并可能失败。
    // 这里不能用 `?` 直接返回 —— updating 已经置为 true，
    // 不显式复位就会把「正在更新」状态永久卡住（后续更新/引导安装全部被 err_update_busy 挡住）。
    let cwd = match config::workspace_cwd(&cfg) {
        Ok(c) => c,
        Err(e) => {
            state.updating.store(false, Ordering::SeqCst);
            set_status(&app, "error", Some(e.clone()));
            return Err(e);
        }
    };
    // 更新要装回**DSH 现在所在的那个全局目录**（自定义安装位置时不能装到默认目录去，
// 那会在机器上留下第二份 DSH，检测到哪一份就变得看运气）。
    let update_prefix = npm_prefix_from_dsh_path(&cfg);
    let update_cache = npm_cache_for_use(&cfg);

    // 顺手把「DSH 实际所在的目录」记进 npm 自己的配置（`~/.npmrc` 的 `prefix=`）——
    // 与引导安装那条路（setup_install_dsh）同一个理由，但这里还多一层意义：
    // **旧版本装好的机器只能靠这条路被治好**。那些机器当初是用一次性 `--prefix` 装的，
    // 配置里什么都没留下，于是裸 `npm uninstall -g <包名>` 至今卸不掉（会在默认目录里
    // 找到「没装这个包」而平静退出）。用户升级本程序后，DSH 未必会重新走一遍引导，
    // 但一定会点「更新 DSH」—— 把修复挂在这条必经之路上。
    //
    // 失败不打断更新（失败只留一行日志）：`--prefix` 仍在，更新本身照样装回原地。
    if let Some(d) = update_prefix.as_deref() {
        if let Some((note, is_fail)) = sync_npm_prefix(&app, d, &cfg.package_name) {
            if is_fail {
                logger::append_line(&logger::desktop_log_path(&app), &note);
            }
            emit_log(&app, "update", note);
        }
    }

    let args: Vec<String> = dsh_install_args(
        &format!("{}@{}", cfg.package_name, tag),
        update_prefix.as_deref(),
        update_cache.as_deref(),
        registry_arg.as_deref(),
    );
    let args_display = args.join(" ");
    // 记下「这次实际用的源」：失败时回给前端预填输入框。
    // 用户填了就是那个值；没填就现读一次生效值（读不到就空串，前端会显示占位符）。
    let registry_used: String = match registry_arg.as_deref() {
        Some(r) => r.to_string(),
        None => detect::npm_effective_registry(&cwd).unwrap_or_default(),
    };

    let app2 = app.clone();
    std::thread::spawn(move || {
        // 下载进度：计数 npm 的 http fetch 日志行，每秒向页面进度区回报一次
        let fetch_counter = Arc::new(AtomicUsize::new(0));
        // 失败时要从中认出错误码的输出尾部（只留最后 LOG_TAIL_LINES 行）
        let output_tail: Arc<std::sync::Mutex<std::collections::VecDeque<String>>> =
            Arc::new(std::sync::Mutex::new(std::collections::VecDeque::new()));
        let npm_done = Arc::new(AtomicBool::new(false));
        {
            let app_tick = app2.clone();
            let counter = fetch_counter.clone();
            let done_flag = npm_done.clone();
            let started = Instant::now();
            std::thread::spawn(move || {
                while !done_flag.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(1000));
                    if done_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let fetched = counter.load(Ordering::Relaxed);
                    let secs = started.elapsed().as_secs();
                    let _ = app_tick.emit(
                        "update-progress",
                        UpdateProgress {
                            fetched,
                            secs,
                            message: i18n::fmt("update_npm_progress", &[&fetched, &secs]),
                        },
                    );
                }
            });
        }

        let result: Result<i32, String> = (|| {
            let mut cmd = command_for(&npm_prog, &args)?;
            cmd.current_dir(&cwd);
            // npm.cmd 自身能找到 node，但它派生的安装脚本调的是裸 `node`：必须给出补好的 PATH。
            // toolchain 改造（方案 §4.2）：受管工具与 MSVC 的增量前置（overlay 为空时
            // 行为与原来一致 —— path_with_prefix 对现有 PATH 只去重、不改序）。
            let tc_overlay =
                crate::toolchain::spawn_env(&crate::toolchain::store::toolchain_root(&app2));
            let spawn_path = tc_overlay
                .path_with_prefix(Some(detect::child_path_for(&[npm_prog.as_str()]).as_os_str()));
            cmd.env("PATH", &spawn_path);
            for (k, v) in &tc_overlay.vars {
                cmd.env(k, v);
            }
            emit_log(
                &app2,
                "update",
                i18n::fmt("log_spawn_path", &[&spawn_path.to_string_lossy()]),
            );
            // loglevel=http：npm 会把每次 registry 请求打成一行日志，据此统计「已获取 N 个包文件」
            cmd.env("npm_config_loglevel", "http");
            apply_no_window(&mut cmd);
            cmd.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());

            let mut child = cmd
                .spawn()
                .map_err(|e| i18n::fmt("err_npm_spawn", &[&e.to_string()]))?;
            let pid = child.id();

            // npm 进程也放入独立 Job Object：更新期间本程序退出则一并结束，避免残留
            #[cfg(windows)]
            {
                let state = app2.state::<AppState>();
                if let Some(j) = win::create_kill_on_close_job(pid) {
                    *state.update_job.lock().unwrap() = Some(j);
                }
            }

            emit_log(
                &app2,
                "update",
                i18n::fmt(
                    "log_update_cmd",
                    &[&npm_prog, &args_display, &cwd, &pid],
                ),
            );

            if let Some(so) = child.stdout.take() {
                spawn_log_reader(
                    app2.clone(),
                    so,
                    "update",
                    "update-log",
                    false,
                    None,
                    Some(fetch_counter.clone()),
                    Some(output_tail.clone()),
                );
            }
            if let Some(se) = child.stderr.take() {
                spawn_log_reader(
                    app2.clone(),
                    se,
                    "update",
                    "update-log",
                    false,
                    None,
                    Some(fetch_counter.clone()),
                    Some(output_tail.clone()),
                );
            }

            child
                .wait()
                .map(|s| s.code().unwrap_or(-1))
                .map_err(|e| i18n::fmt("err_npm_wait", &[&e.to_string()]))
        })();
        // npm 进程已退出：停止上面的进度回报线程
        npm_done.store(true, Ordering::Relaxed);

        let state = app2.state::<AppState>();
        state.close_update_job();
        match result {
            Ok(0) => {
                emit_log(&app2, "update", i18n::t("log_update_ok").to_string());
                // ---- toolchain：更新后的约束重读（方案 §1.1b 最关键的触发点）----
                // 通道变动真正发生在这里：装完新包立刻重读它的 package.json 约束，
                // 把新的 effective_min 与当前 Node 比对，不合规就明确告警（不阻断 ——
                // 包已经装好，用户需要的是知道接下来会发生什么）。
                crate::toolchain::recheck_after_dsh_update(&app2);
                // 关键：必须在发出 update-finished **之前**把状态从「updating」复位为「idle」。
                // 前端收到该事件会立刻 invoke start_dsh，而 start_internal 看到
                // status=="updating" 会以 err_status_locked 拒绝启动 —— 之前这里漏了复位，
                // 导致「npm 更新成功但自动重启失败」，页面永久卡在「正在更新DSH」。
                set_status(&app2, "idle", None);
                state.updating.store(false, Ordering::SeqCst);
                let _ = app2.emit(
                    "update-finished",
                    UpdateFinished {
                        success: true,
                        message: i18n::t("msg_update_success").to_string(),
                        error_hint: String::new(),
                        registry_used: String::new(),
                    },
                );
            }
            Ok(code) => {
                emit_log(
                    &app2,
                    "update",
                    i18n::fmt("log_update_fail_code", &[&code]),
                );
                // 把尾部拼起来交给翻译函数：npm 的真实原因（EIDLETIMEOUT 等）
                // 只出现在这里，界面上光有退出码等于什么都没说。
                let tail_text = output_tail
                    .lock()
                    .map(|g| g.iter().cloned().collect::<Vec<_>>().join("\n"))
                    .unwrap_or_default();
                let hint = npm_failure_hint(&tail_text);
                // 认出了原因就把原因写进日志（一句人话），方便事后复盘
                if !hint.is_empty() {
                    emit_log(&app2, "update", hint.clone());
                }
                let _ = app2.emit(
                    "update-finished",
                    UpdateFinished {
                        success: false,
                        message: i18n::fmt("msg_update_fail_code", &[&code]),
                        error_hint: hint,
                        registry_used: registry_used.clone(),
                    },
                );
                set_status(&app2, "idle", None);
            }
            Err(e) => {
                emit_log(&app2, "update", format!("[update] {}", e));
                let _ = app2.emit(
                    "update-finished",
                    UpdateFinished {
                        success: false,
                        message: e,
                        error_hint: String::new(),
                        registry_used: registry_used.clone(),
                    },
                );
                set_status(&app2, "idle", None);
            }
        }
        state.updating.store(false, Ordering::SeqCst);
    });

    Ok(())
}

// ---------- 文件 / 目录选择 ----------

#[tauri::command]
pub fn pick_exec_path(app: AppHandle, kind: String) {
    use tauri_plugin_dialog::DialogExt;
    let app2 = app.clone();
    app.dialog()
        .file()
        .add_filter(i18n::t("pick_filter_exec"), &["cmd", "bat", "exe"])
        .pick_file(move |file| {
            if let Some(f) = file {
                if let Ok(p) = f.into_path() {
                    let _ = app2.emit(
                        "path-picked",
                        serde_json::json!({ "kind": kind, "path": p.to_string_lossy() }),
                    );
                }
            }
        });
}

#[tauri::command]
pub fn pick_folder(app: AppHandle, kind: String) {
    use tauri_plugin_dialog::DialogExt;
    let app2 = app.clone();
    app.dialog().file().pick_folder(move |file| {
        if let Some(f) = file {
            if let Ok(p) = f.into_path() {
                let _ = app2.emit(
                    "path-picked",
                    serde_json::json!({ "kind": kind, "path": p.to_string_lossy() }),
                );
            }
        }
    });
}

/// 首选项「自选背景音乐」：挑一个音频文件。
///
/// 过滤器只列 WebView2 能解码的格式（与 config::MUSIC_EXTS 同一份名单），
/// 而**不做**任何自动纠错 —— 用户在对话框里选错扩展名时，明确拒绝比"默默放行
/// 一个启动时没声音的路径"要好排查（见 err_music_ext 的文案）。
#[tauri::command]
pub fn pick_music_file(app: AppHandle, kind: String) {
    use tauri_plugin_dialog::DialogExt;
    let app2 = app.clone();
    app.dialog()
        .file()
        .add_filter(
            i18n::t("pick_filter_music"),
            &["mp3", "wav", "m4a", "ogg", "flac"],
        )
        .pick_file(move |file| {
            if let Some(f) = file {
                if let Ok(p) = f.into_path() {
                    let _ = app2.emit(
                        "path-picked",
                        serde_json::json!({ "kind": kind, "path": p.to_string_lossy() }),
                    );
                }
            }
        });
}

/// 读启动等待页要播的那**一个**音乐文件，回给前端在内存里播放。
///
/// 返回 `None` = 配置里没选文件（用内置曲，前端走 Web Audio 合成），
/// 这不是错误 —— 用 `Option` 而不是塞一个哨兵字符串，免得前端把"正常"当"失败"。
///
/// 为什么不走 assetProtocol（让前端自己 `convertFileSrc` 播本地文件）：
/// tauri.conf.json 里 assetProtocol 是**刻意关掉的**。打开它等于给内嵌的
/// DSH 页面（不可信的 http://127.0.0.1:3080 来源，capabilities/default.json
/// 的注释明确警告过）也开了「读本机任意文件」的门 —— 为了播放一段音乐不值得。
///
/// 关键设计：**不接受调用方传路径**。路径只从配置里取，且那张表里只有
/// 用户在首选项里亲自选中的那一个文件。所以即便有人能调这条命令，
/// 也拿不到「任意路径 → 任意文件内容」这个原语（顶多读到用户自己指定的那首歌）。
///
/// 返回 base64 而不是原始字节：Tauri 的 IPC 是 JSON，Vec<u8> 会被序列化成
/// 一长串数字（体积翻好几倍）。前端拿到后转 Blob → objectURL 播放。
#[derive(Serialize)]
pub struct StartupMusic {
    /// 文件内容（base64，无换行）
    pub data: String,
    /// 由扩展名推出的 MIME，给 <audio> 一个正确的类型
    pub mime: String,
    /// 文件名（含扩展名），只用于首选项里显示"正在播哪个文件"
    pub name: String,
}

/// 扩展名 → MIME。名单与 config::MUSIC_EXTS 一致；取不到就回退成
/// `application/octet-stream`（前端照样按字节解码，交给 WebView2 自己认）。
fn music_mime(ext_lower: &str) -> &'static str {
    match ext_lower {
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        "m4a" => "audio/mp4",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        _ => "application/octet-stream",
    }
}

/// base64 编码（标准字母表，带填充）。刻意不引新依赖：
/// 一个几十行的编码函数，比给 Cargo.toml / Cargo.lock 加一条依赖划算得多
/// （CI 用 `cargo test --lib`，多一个依赖就多一处要更新的锁文件）。
fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[tauri::command]
pub fn read_startup_music(app: AppHandle) -> Result<Option<StartupMusic>, String> {
    let cfg = config::load(&app);
    let raw = cfg.startup_music_path.trim().to_string();
    // 空 = 用内置曲（Web Audio 现场合成），不需要读任何文件。
    // 用 None 表示「不是错误」，前端据此走内置曲。
    if raw.is_empty() {
        return Ok(None);
    }
    // 形状校验在这一步**再跑一次**，而不是只信保存入口：config.json 是明文，
    // 能被本用户下任何进程改写（MEDIUM-3 开头那段讲的就是这件事）
    let norm = config::validate_music_path(&raw)?;
    let md = std::fs::metadata(&norm).map_err(|_| i18n::fmt("err_music_missing", &[&norm]))?;
    if !md.is_file() {
        return Err(i18n::fmt("err_music_missing", &[&norm]));
    }
    if md.len() > config::MUSIC_MAX_BYTES {
        return Err(i18n::fmt("err_music_too_big", &[&norm]));
    }
    let bytes =
        std::fs::read(&norm).map_err(|e| i18n::fmt("err_music_read", &[&norm, &e.to_string()]))?;
    let ext = Path::new(&norm)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let name = Path::new(&norm)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_default();
    Ok(Some(StartupMusic {
        data: base64_encode(&bytes),
        mime: music_mime(&ext).to_string(),
        name,
    }))
}

/// 退出 / 关窗时的兜底清理（幂等，可安全重复调用）。
/// 日常与安全模式两个子进程都要清：无论走哪条退出路径（正常退出、点 X 退出、
/// 窗口销毁），都不能留下孤儿 dsh 进程占用 3080/3081 端口。
/// 强杀桌面进程的场景由 Job Object（KILL_ON_JOB_CLOSE）在内核层兜底。
pub fn cleanup_sync(app: &AppHandle) {
    let _ = stop_internal(app);
    crate::safe::cleanup_safe_sync(app);
}

// ---------- 开机自启 ----------

/// 查询操作系统层面是否已注册开机自启
#[tauri::command]
pub fn is_autostart_enabled(app: AppHandle) -> bool {
    use tauri_plugin_autostart::ManagerExt;
    app.autolaunch().is_enabled().unwrap_or(false)
}

/// 注册 / 取消开机自启；写入位置由官方插件自动选择（Windows: HKCU\...\Run）
#[tauri::command]
pub fn set_autostart(app: AppHandle, enabled: bool) -> Result<(), String> {
    use tauri_plugin_autostart::ManagerExt;
    let mgr = app.autolaunch();
    if enabled {
        mgr.enable().map_err(|e| i18n::fmt("err_autostart_enable", &[&e.to_string()]))?;
        emit_log(&app, "launcher", i18n::t("log_autostart_on").to_string());
    } else {
        mgr.disable().map_err(|e| i18n::fmt("err_autostart_disable", &[&e.to_string()]))?;
        emit_log(&app, "launcher", i18n::t("log_autostart_off").to_string());
    }
    // 同步托盘菜单勾选（通过查找 managed state；lib.rs 定义）
    sync_tray_autostart_checked(&app, enabled);
    Ok(())
}

/// 通知前端托盘菜单勾选变化（前端据此刷新设置开关）
fn sync_tray_autostart_checked(app: &AppHandle, enabled: bool) {
    // 通过 emit 通知前端刷新 UI 开关。结构仅取 stream 字段（line 为空）即可。
    let _ = app.emit(
        "autostart-changed",
        LogEvent {
            stream: "launcher".to_string(),
            line: if enabled { "on".to_string() } else { "off".to_string() },
        },
    );
}

/// 当前进程是否由「开机自启」触发（前端据此判断是否需要显示延迟提示）
#[tauri::command]
pub fn was_launched_by_autostart(app: AppHandle) -> bool {
    app.state::<AppState>()
        .launched_by_autostart
        .load(Ordering::SeqCst)
}

// ---------- 工具命令（日志目录 / 浏览器 / 端口检查 / 环境检测） ----------

/// 打开 Desktop 日志目录（%APPDATA%\com.dsh.desktop）
#[tauri::command]
pub fn open_log_dir(app: AppHandle) -> Result<(), String> {
    let dir = config::config_dir(&app);
    std::fs::create_dir_all(&dir).map_err(|e| {
        i18n::fmt("err_logdir_create", &[&dir.display().to_string(), &e.to_string()])
    })?;
    Command::new("explorer")
        .arg(dir.as_os_str())
        .spawn()
        .map_err(|e| i18n::fmt("err_logdir_open", &[&e.to_string()]))?;
    Ok(())
}

/// `%SystemRoot%\System32\rundll32.exe`（拿不到 SystemRoot 时退回裸名）。
fn rundll32_path() -> PathBuf {
    rundll32_in(std::env::var("SystemRoot").ok().as_deref())
}

/// 纯函数版本，便于单测：`system_root` 为 `None` 或全空白 = 拿不到。
fn rundll32_in(system_root: Option<&str>) -> PathBuf {
    match system_root.map(str::trim).filter(|s| !s.is_empty()) {
        Some(root) => PathBuf::from(root).join("System32").join("rundll32.exe"),
        None => PathBuf::from("rundll32.exe"),
    }
}

/// 用系统默认浏览器打开链接（仅允许 http/https，用于引导页打开官网等）
///
/// 安全审查 L-5：原来是 `explorer <url>`。参数经 argv 直传、本来就没有 shell 注入，
/// 但 explorer 首先是个文件管理器、其次才是协议启动器，它对含特殊字符的 URL 有自己的
/// 解析规则；`rundll32 url.dll,FileProtocolHandler` 则明确地把参数交给 ShellExecute
/// 的 URL 处理路径，行为可预期得多。
///
/// 顺带用 `rundll32_path()` 给出 **System32 的绝对路径**：CreateProcess 的搜索顺序里
/// 「当前目录」排在系统目录之前，裸名字等于把「在启动器自己的 cwd 里放一个同名 exe」
/// 变成一条可执行路径 —— 没有任何理由为这行代码留这个口子。
#[tauri::command]
pub fn open_in_browser(url: String) -> Result<(), String> {
    let u = url.trim();
    if !(u.starts_with("http://") || u.starts_with("https://")) {
        return Err(i18n::fmt("err_bad_url", &[&u.to_string()]));
    }
    Command::new(rundll32_path())
        .arg("url.dll,FileProtocolHandler")
        // URL 作为**独立 argv** 传给 rundll32，不经任何字符串拼接
        .arg(u)
        .spawn()
        .map_err(|e| i18n::fmt("err_browser_open", &[&e.to_string()]))?;
    Ok(())
}

/// 检查配置端口当前是否被占用（端口占用面板的「重新检测」按钮使用）
#[tauri::command]
pub async fn check_port(app: AppHandle) -> Result<PortCheck, String> {
    let cfg = config::load(&app);
    Ok(PortCheck { port: cfg.port, in_use: port_in_use(cfg.port) })
}

/// 桌面端自身的版本号（首选项顶部的版本行使用）。
/// 与 check_versions 的区别：那个查的是 DSH（npm 包）的版本 —— 右上角状态栏显示
/// 的也是它；本程序自己的版本号此前在前端没有来源，这里从 Tauri 的 package_info
/// 取（它来自 tauri.conf.json 的 version，与 package.json / Cargo.toml 由
/// scripts/check-versions.js 强制保持一致）。纯读编译期常量，无 IO。
#[tauri::command]
pub fn desktop_version(app: AppHandle) -> String {
    app.package_info().version.to_string()
}

/// 完整环境检测（强制刷新缓存）：Node.js / npm / DSH / pnpm 的存在性、路径与版本
#[tauri::command]
pub async fn detect_environment(_app: AppHandle) -> Result<detect::EnvDetection, String> {
    // full_detect 会连着跑几组子进程（node --version、pnpm --version、npm config get
    // prefix，每组都带超时上限），最坏要占十几秒。放在 async 函数里同步跑会卡住
    // 运行时的工作线程 —— 与 python_status 同一条教训（见那里的说明），挪去阻塞线程。
    tauri::async_runtime::spawn_blocking(detect::full_detect)
        .await
        .map_err(|e| e.to_string())
}

// ---------- 首次运行引导安装（要求七；不内置 Node/DSH，只在线引导官方安装包） ----------

/// 发一条阶段性进度（前端 + desktop.log）。
///
/// 对 py_bridge 可见：桥接的「释放 → 注册」是基本安装的**后续阶段**，
/// 必须复用同一条通道，否则设置页的进度区会停在 pip 那一步不动。
pub(crate) fn setup_progress(app: &AppHandle, phase: &str, msg: &str) {
    let _ = app.emit(
        "setup-status",
        SetupStatus { phase: phase.to_string(), message: msg.to_string() },
    );
    logger::append_line(
        &logger::desktop_log_path(app),
        &format!("[setup][{}] {}", phase, msg),
    );
}

/// 引导安装 Node.js：下载官方 LTS MSI → 启动安装程序 → 等待 → 验证。
/// 失败时给出明确原因（无网络/下载失败/权限不足/用户取消），绝不静默失败。
///
/// `dir` = 用户在向导里指定的安装目录（留空 = 用官方默认目录）。
/// 它会被原样交给一个**提权**的官方 MSI，所以先在这里校验（复用 config.rs 的
/// 路径校验），不合法就直接返回 —— 既不必白白下载 30MB，也不占用 busy 状态。
///
/// 参数名刻意用**单词** `dir` 而不是 `install_dir`：Tauri 的 command 参数会在
/// camelCase / snake_case 之间做风格转换，而 `Option<String>` 在键名对不上时
/// 会**静默变成 None**（= 悄悄用回默认目录，正是最该避免的那种失败）。
/// 单词名在哪种风格下都一致，前端 `invoke('setup_install_node', { dir })` 不会踩到。
/// 要改成多词名，请先确认前端的键名与转换规则。
#[tauri::command]
pub async fn setup_install_node(app: AppHandle, dir: Option<String>) -> Result<(), String> {
    let target = config::validate_node_install_dir(dir.as_deref().unwrap_or(""))?;
    {
        let state = app.state::<AppState>();
        if state.setup_busy.swap(true, Ordering::SeqCst) {
            return Err(i18n::t("err_setup_busy").to_string());
        }
    }
    let app2 = app.clone();
    std::thread::spawn(move || {
        let outcome = install_node_blocking(&app2, target.as_deref());
        let outcome = match outcome {
            // Node 装好后**自动补装 pnpm**（用户拍板的流程：首装 Node 成功即执行
            // `npm install -g pnpm`，好让 DSH 装好后能用它安装插件）。
            // 补装的任何结果都只作为追加提示：pnpm 没装上不能把「Node 已装好」
            // 改判成失败 —— 两者是各自独立的事实。
            Ok(msg) => {
                let note = pnpm_note_after_node_install(&app2);
                Ok(if note.is_empty() {
                    msg
                } else {
                    format!("{}\n{}", msg, note)
                })
            }
            Err(e) => Err(e),
        };
        let (ok, msg) = match outcome {
            Ok(m) => (true, m),
            Err(e) => (false, e),
        };
        logger::append_line(
            &logger::desktop_log_path(&app2),
            &i18n::fmt(
                "setup_node_result_line",
                &[
                    &i18n::t(if ok { "setup_word_ok" } else { "setup_word_fail" }),
                    &msg,
                ],
            ),
        );
        let _ = app2.emit(
            "setup-result",
            SetupResult { target: "node".to_string(), success: ok, message: msg },
        );
        app2.state::<AppState>().setup_busy.store(false, Ordering::SeqCst);
    });
    Ok(())
}

/// Node.js 官方 x64 MSI 实际约 30MB：低于下限说明下载不完整，高于上限按异常处理
/// （上限同时是读入内存前的一道保险，避免用任意大的文件把内存打满）。
const NODE_MSI_MIN_BYTES: u64 = 10 * 1024 * 1024;
const NODE_MSI_MAX_BYTES: u64 = 200 * 1024 * 1024;

// ---------- 引导安装 pnpm（Node 就绪后补装，供之后安装 DSH 插件使用） ----------
//
// 两条入口，共用同一个 install_pnpm_blocking：
//   ① 向导「缺少 pnpm」一步的一键安装（setup_install_pnpm，自己占 setup_busy）；
//   ② 首次自动安装 Node 成功之后的补装（跑在 Node 那条线程里，setup_busy 已被
//      Node 占着 —— 所以下面这些函数**不碰任何状态标志**，只干活）。

/// `npm install -g pnpm` 并**核对装完能探测到 pnpm** 才算成功。
///
/// 为什么不能只看退出码：与 Node/DSH 同一条教训 —— npm 报告成功 ≠ 终端里能用
/// （npm 的全局目录不在 PATH、或 `.npmrc` 配了 prefix 落到别处时，两者会分家）。
/// 成功时返回 pnpm 的实际路径（展示用）。
fn install_pnpm_blocking(app: &AppHandle) -> Result<String, String> {
    let npm = detect::find_npm_cmd()
        .ok_or_else(|| i18n::t("setup_pnpm_npm_missing").to_string())?;
    let npm_s = npm.to_string_lossy().to_string();
    let args: Vec<String> = vec![
        "install".to_string(),
        "-g".to_string(),
        "pnpm".to_string(),
    ];
    setup_progress(app, "install", &i18n::fmt("setup_pnpm_executing", &[&npm_s]));
    // 复用 run_cmd_capture：它已经带超时、不弹窗口，并给子进程补 PATH
    // （刚装完 Node 时本进程 PATH 还是旧快照，裸 `node` 要靠它才能被解析到）。
    // pnpm 很小（几 MB），10 分钟是宽松上限，只为网络极差时能自己收场。
    // TODO(toolchain): 切到 toolchain::spawn
    // 走 `npm install -g pnpm` 装进 npm 自己的全局目录；v1 保持原样（受管安装走
    // toolchain::managed::install_npm_pkg，装进受管目录，是另一条路径）。
    let (ok, out) = run_cmd_capture(&npm_s, &args, "", Duration::from_secs(10 * 60))?;
    // 输出落盘：成功也留痕（排查「装到哪去了」时唯一能查到的现场）
    if !out.trim().is_empty() {
        logger::append_line(
            &logger::desktop_log_path(app),
            &format!("[setup][pnpm] {}", out.trim()),
        );
    }
    if !ok {
        return Err(i18n::fmt("setup_pnpm_fail", &[&output_tail(&out)]));
    }

    setup_progress(app, "verify", i18n::t("setup_pnpm_verifying"));
    detect::invalidate_cache();
    if let Some(p) = detect::find_pnpm_cmd() {
        let path = p.to_string_lossy().to_string();
        verify_pnpm_new_enough(&p)?;
        setup_progress(app, "verify", &i18n::fmt("setup_pnpm_detected", &[&path]));
        return Ok(path);
    }
    // npm 的全局目录不在 PATH 里（`.npmrc` 配过 prefix 之类）：直接到那儿找，
    // 找到就登记为额外 bin 目录 —— 否则向导会一直显示「缺少 pnpm」，
    // 哪怕我们刚刚亲手把它装上（与 DSH 自定义安装位置同一条处理逻辑）。
    let prefix = detect::default_npm_prefix();
    if !prefix.is_empty() {
        let hit = ["pnpm.cmd", "pnpm.exe"]
            .iter()
            .map(|n| Path::new(&prefix).join(*n))
            .find(|p| p.is_file());
        if let Some(p) = hit {
            let path = p.to_string_lossy().to_string();
            detect::add_extra_bin_dir(PathBuf::from(&prefix));
            verify_pnpm_new_enough(&p)?;
            setup_progress(app, "verify", &i18n::fmt("setup_pnpm_detected", &[&path]));
            return Ok(path);
        }
    }
    Err(i18n::t("setup_pnpm_notfound").to_string())
}

/// 装完 / 更新完核对版本 **≥ PNPM_MIN_VERSION**，不够就报错。
///
/// 为什么装完还要再问一次：`npm install -g pnpm` 走的是当前 npm 源，私有镜像、企业代理、
/// 离线缓存完全可能给回一个旧版 —— 退出码 0、`pnpm` 也在 PATH 上，唯独版本不够。
/// 这正是「pnpm 必须 ≥ 11.26.0」这条要求的收口点：不核对就等于把要求写在了文档里。
///
/// 版本**读不出**时不拦（与 detect.rs 那条「unknown 不判过低」同一纪律），
/// 只是拿不准时不去冤枉一次成功安装。
fn verify_pnpm_new_enough(p: &Path) -> Result<(), String> {
    let Some(raw) = detect::quick_version(p, 10) else {
        return Ok(());
    };
    let v = raw.trim().to_string();
    if v.is_empty() {
        return Ok(());
    }
    if detect::pnpm_version_at_least_min(&v) == Some(false) {
        return Err(i18n::fmt(
            "setup_pnpm_too_old_after",
            &[&v, &detect::PNPM_MIN_VERSION_LABEL.to_string()],
        ));
    }
    Ok(())
}

/// 失败提示里带的输出片段：**末尾**若干字符，压成单行。
///
/// 取末尾：npm 的报错（EACCES / ENOTFOUND / 网络错误）总是打在最后，取头部只会拿到
/// 「npm warn …」这类噪声。压成单行：结果提示是一行文本，原始输出里的换行与连续空白
/// 只会把它撑成好几行、把真正的原因挤出视野（完整输出已经原样写进 desktop.log，
/// 见上面那行 `[setup][pnpm]`）。截断则是为了别把整屏 ANSI 转义塞进 toast。
fn output_tail(out: &str) -> String {
    const MAX: usize = 400;
    let flat = out.split_whitespace().collect::<Vec<_>>().join(" ");
    let len = flat.chars().count();
    if len <= MAX {
        return flat;
    }
    format!("…{}", flat.chars().skip(len - MAX).collect::<String>())
}

/// 首次自动安装 Node 成功后的 pnpm 补装，返回要拼进成功提示的附加行。
///
/// - 本机已有 pnpm → 空串（什么都不用做，也别去动它）；
/// - 刚装好 → `setup_pnpm_auto_ok`（带实际路径）；
/// - 失败 → `setup_pnpm_auto_fail`（**不改判 Node 的结果**，只告诉用户可去向导重试）。
fn pnpm_note_after_node_install(app: &AppHandle) -> String {
    if detect::find_pnpm_cmd().is_some() {
        return String::new();
    }
    match install_pnpm_blocking(app) {
        Ok(path) => i18n::fmt("setup_pnpm_auto_ok", &[&path]),
        Err(e) => i18n::fmt("setup_pnpm_auto_fail", &[&e]),
    }
}

/// 向导「缺少 pnpm」一步的一键安装：`npm install -g pnpm`。
///
/// 与 setup_install_node 共用 setup_busy（同一时刻只允许一个引导安装任务）；
/// 结果经 setup-result（target = "pnpm"）事件回传，进度走 setup-status。
/// pnpm **不加 `--prefix`**：它要装进 npm 自己的全局目录 —— 那通常就在 PATH 里，
/// 装到别处反而要额外处理 PATH（DSH 那步的「安装位置」是另一回事）。
#[tauri::command]
pub async fn setup_install_pnpm(app: AppHandle) -> Result<(), String> {
    {
        let state = app.state::<AppState>();
        if state.setup_busy.swap(true, Ordering::SeqCst) {
            return Err(i18n::t("err_setup_busy").to_string());
        }
    }
    let app2 = app.clone();
    std::thread::spawn(move || {
        let outcome = install_pnpm_blocking(&app2);
        let (ok, msg) = match outcome {
            Ok(m) => (true, m),
            Err(e) => (false, e),
        };
        logger::append_line(
            &logger::desktop_log_path(&app2),
            &i18n::fmt(
                "setup_pnpm_result_line",
                &[
                    &i18n::t(if ok { "setup_word_ok" } else { "setup_word_fail" }),
                    &msg,
                ],
            ),
        );
        let _ = app2.emit(
            "setup-result",
            SetupResult { target: "pnpm".to_string(), success: ok, message: msg },
        );
        app2.state::<AppState>().setup_busy.store(false, Ordering::SeqCst);
    });
    Ok(())
}

// ---------- 首选项「Python 环境」块：状态检测 + 基本安装 / 数据分析扩展包 ----------
//
// 后端三件事：
//   ① `python_status`              —— 只读：有没有可用的 Python、什么版本、两组推荐包装了没；
//   ② `setup_install_python`       —— 基本安装：必要时先装 Python 本体，再装办公文档读写包；
//   ③ `setup_install_python_extra` —— 数据分析扩展包（用户在基本安装之后再点一次）。
//
// 进度走 `setup-status`，结果走 `setup-result`（target = "python" / "python-extra"），
// pip 的逐行输出走 `python-log`。与首装向导**共用 setup_busy**：同一时刻只允许一个
// 安装任务，所以向导不会和 Python 安装抢进度区，撞上时前端拿到 err_setup_busy 即可。

/// 基本安装的包。**顺序与拼写必须与前端 `py_packages_html` 的文案一致**（改这里就同步改 i18n.js）。
///
/// **为什么是裸 `markitdown` 而不是 `markitdown[all]`**（2026-10-17 收窄依赖边界）：
/// `[all]` 会把 18 个 extras 全带上，其中 azure-ai-*（5 个包）、pydub、
/// speechrecognition、youtube-transcript-api、xlrd 这些桥接**根本不用**
/// （Azure 转换要凭据、音频转写要 ffmpeg、YouTube 要联网抓字幕），
/// 却让每次「基本安装」多下载几十 MB、多出 20 个包的升级面。
///
/// 换成裸 `markitdown` 后**必须显式补回**三个它自己不再带的包 ——
/// 否则 PDF / DOCX 转换会直接坏掉（真机实测过的失败模式）：
///   · `pdfminer-six` + `pdfplumber` → `_pdf_converter` 缺一不可
///   · `mammoth`                     → `_docx_converter` 的唯一后端
/// 另外补 `olefile`（Outlook .msg 转换器用），保持与 `[all]` 时的能力等价。
///
/// 注意 `[all]` 在 argv 里曾是**单个参数**：我们不经 shell 直接把字符串丢给
/// CreateProcess，所以既不需要引号也不该加引号（加了 pip 会去找一个名字里带
/// 引号的包）。现在不再有 extras 语法，这条约束自然消失。
/// 同理它要求 Python ≥ 3.10，见 detect.rs。
///
/// **`pypdf` 为什么进基本安装**（2026-10-24 决策，见 plans/doc-route-oxr-plan.md §13）：
/// 三路路由的云端引擎单次上限是 20 页 / 10MB，超过要按 20 页切片（最多 3 片 = 60 页），
/// 而切片与「扫描件 PDF 抽页内图给视觉模型」都需要它。纯 Python、无 C 扩展、约 300KB，
/// 与 pdfminer / pdfplumber / mammoth 同类（都是「某种格式的后端」）。
/// 不进扩展包：`PY_EXTRA_PKGS` 是**数据分析扩展包**，且有一条测试把它钉死在 4 项。
/// 代码仍要能在**没装**时优雅退化（旧版基本安装里没有它）：>20 页时给出
/// 「请点一次基本安装」的可操作提示，抽不出页内图时回落云端版面模型。
/// **`firecrawl-anydoc` 为什么进基本安装**（2026-11-12 第二步，bake-off go/no-go §9）：
/// fast 路的 DOCX / CSV / 干净文本层 PDF / LaTeX PDF 改由 anydoc（Rust 引擎）首选，
/// 标题层级与表格保真更好、比 markitdown 快 38–52 倍、失败会说话（NeedsOcrError/
/// UnsupportedError）。**钉版 ==0.2.4**：0.2.x 行为随小版本变化（连字丢失在
/// 0.2.3→0.2.4 之间被修复），升级必须重跑 bake-off（anydoc-bakeoff-report.md）。
/// 零 Python 运行时依赖（`Requires` 为空）的 abi3 wheel，pip 装 = 解包，无编译。
/// 缺席时 fast 路整体回落 markitdown（桥接侧已优雅退化，状态行单独可见它）。
const PY_BASIC_PKGS: [&str; 14] = [
    "markitdown",
    "pdfminer-six",
    "pdfplumber",
    "pypdf",
    "mammoth",
    "olefile",
    "python-docx",
    "python-pptx",
    "openpyxl",
    "XlsxWriter",
    "lxml",
    "Pillow",
    "et_xmlfile",
    "firecrawl-anydoc==0.2.4",
];

/// `typing_extensions` 曾经单列在基本清单里，但它是**纯传递依赖**
/// （python-pptx / pydantic 之类会自己带），不装它也不会缺 —— 而装了它
/// 会让「基本安装」多一条与上游版本打架的可能。2026-10-17 收窄依赖边界时移除。
/// 保留这条注释是为了说明「它消失不是漏写」。见 PY_BASIC_MODULES 的对应调整。

/// 桥接运行时：**单独一个常量、同一次 pip 装完**（不另起一条命令）。
///
/// 之所以与办公包分开成常量而不是并进 PY_BASIC_PKGS：它的作用不是「给 AI 用的库」，
/// 而是「把那些库挂成 DSH 工具的运行时」。日志与错误文案要能分开说清是哪一部分挂了
/// （`dsh-python-bridge` 装不上 = 桥接不可用，不等于办公库没装上），而
/// `pip_install_blocking` 只接受一组包，所以这里用 `basic_install_pkgs()` 拼出并集。
const PY_BRIDGE_PKGS: [&str; 1] = ["dsh-python-bridge"];

/// 数据分析扩展包（同样与前端文案同源）。
///
/// **2026-10-17 收窄依赖边界时去掉了 `six`**：它是 `markdownify` 的传递依赖
/// （裸 `markitdown` 也照样带进来），单列它只是让 pip 多打印一行
/// `Requirement already satisfied`，对能力没有任何增益。
///
/// 剩下的四个在裸 `markitdown` 下**真正归扩展包所有**：
///   · `pandas` / `python-dateutil` / `tzdata` —— 不再由 `markitdown[all]` 带入
///   · `numpy` —— 仍会被 `magika → onnxruntime` 带进来，但这里是「显式点名」，
///     语义上是扩展包的一部分（且用户卸载后能靠这颗按钮补回）
/// 这正是这颗按钮此前"完全空转"问题的解法：退回裸 markitdown 后，点它
/// 会真的装上东西，而不是只打印 `Requirement already satisfied`。
///
/// ⚠ **numpy 在这里只是「恢复」语义**（把它带回来），**不归「卸载」管** ——
/// 卸载名单见 `PY_EXTRA_UNINSTALL_PKGS`。
const PY_EXTRA_PKGS: [&str; 4] = ["numpy", "pandas", "python-dateutil", "tzdata"];

/// 「卸载数据分析扩展包」真正会卸的三个包 —— **不含 `numpy`**。
///
/// **`numpy` 不能卸**（2026-11-21 实测校正）：裸 `markitdown` 顶层**无条件**
/// `import magika`，而 `magika → onnxruntime` 硬依赖 `numpy`，所以 numpy 随
/// 「基本安装」本来就在（见上面 `PY_EXTRA_PKGS` 的说明）。缺 numpy 时
/// `import onnxruntime` 抛的是干净的 `ImportError`（`import numpy failed`），
/// `import magika` 随之失败，于是裸 `import markitdown` 直接导入不了；同时
/// `onnxruntime` 声明的 `numpy>=1.21.6` 落空，`pip check` 报依赖图与实际安装不一致。
/// 这颗按钮的语义只是「去掉可选的数据分析库」，不是「拆掉 markitdown 的硬依赖」。
///
/// 注意：这里**刻意不改变** `PY_EXTRA_PKGS` 本身 —— 安装按钮仍装四项，
/// numpy 的语义是「恢复」而不是「安装入口」。两边必须同步修改，
/// 由 `the_extra_uninstall_set_is_extras_minus_numpy` 这条测试钉死。
const PY_EXTRA_UNINSTALL_PKGS: [&str; 3] = ["pandas", "python-dateutil", "tzdata"];

/// 上面两组包对应的**导入名**（python-docx → docx、python-dateutil → dateutil、
/// XlsxWriter → xlsxwriter、Pillow → PIL —— 与包名不是一回事）。
/// 状态行回答的是「这些库现在 import 得了吗」，而不是「pip list 里有没有」：
/// 在别的虚拟环境里装过、或文件损坏，都必须以真正能 import 为准。
///
/// `markitdown` 走**包名同名**；`dsh_bridge` 同理 —— 这两个正是「基本安装」之后
/// AI 能不能调起工具的前提，所以它们缺了也要在状态行上体现出来。
///
/// **PDF / DOCX 的两个后端必须在状态行里可见**（2026-10-17 收窄依赖边界时补）：
/// 退回裸 `markitdown` 后，`pdfminer`/`pdfplumber`/`mammoth` 不再由 extras 带入，
/// 而是由基本清单显式安装。它们是**可选导入**（缺了 markitdown 不报错，
/// 只在真正转 PDF/DOCX 时才抛 MissingDependencyException），所以如果只靠
/// 「markitdown 能 import」来判断环境健康，缺了这三个包会显示"一切正常"
/// 而转换实际失败 —— 这正是状态行必须单独检查它们的原因。
///
/// `typing_extensions` 已从清单移除（纯传递依赖，见 PY_BASIC_PKGS 的说明），
/// 这里同步去掉，否则状态行会永远报它缺失。
///
/// `pypdf`（2026-10-30 三路路由）：切片与抽页内图的可选依赖。**必须在这里可见** ——
/// 它缺席时工具不报错、只是 >20 页的 PDF 会给出「请点一次基本安装」的提示，
/// 状态行不查它就等于让用户永远看不到该点哪颗按钮。`requests` 同样只进这一串
/// （它是 markitdown 的传递依赖，进 PY_BASIC_PKGS 只会让 pip 多打一行）。
///
/// `pypdfium2`（2026-11-10）：**页面图渲染的实际执行者**。`prefer="accuracy"` 把页面
/// 转成 PNG 交给 Agent 读，底层是 `pdfplumber.display` → `pypdfium2` → PDFium
/// （Chrome 的 PDF 引擎）。它是 `pdfplumber` 的**硬依赖**（`pypdfium2>=5.9.0`），
/// 装 pdfplumber 必然带上，所以**不进 PY_BASIC_PKGS**；但必须在状态行可见，原因是：
///
///   `import pdfplumber` 成功 ≠ 能渲染 —— `pdfplumber/__init__.py` 不 import
///   `display`，而 `Page.to_image()` 是在函数内部惰性 import 它的。
///   实测：屏蔽 `pypdfium2` 后 `import pdfplumber` 仍然 OK，只有
///   `import pdfplumber.display` 才失败。于是「pypdfium2 损坏/被单独卸载」会让
///   状态行一片绿、渲染却静默失败（降级到 OXR 并写 note，但用户看不出根因）。
///
/// `anydoc`（2026-11-12 第二步）：fast 路首选引擎（firecrawl-anydoc 的导入名）。
/// **必须在这里可见** —— 它缺席时 DOCX/CSV/PDF 的 fast 路会静默回落 markitdown
/// （功能不坏但用户拿不到 anydoc 的结构保真），状态行不查它，用户就永远不知道
/// 差了哪颗按钮。
const PY_BASIC_MODULES: &str = "markitdown dsh_bridge docx pptx openpyxl xlsxwriter lxml PIL et_xmlfile pdfminer pdfplumber pypdfium2 mammoth olefile pypdf requests anydoc";
const PY_EXTRA_MODULES: &str = "numpy pandas dateutil tzdata";

/// 基本安装实际要装的那一组包（办公库 + 桥接运行时），供 pip 与文案共用。
///
/// 返回 Vec 而不是常量数组：`PY_BASIC_PKGS` 与 `PY_BRIDGE_PKGS` 各自保持独立语义，
/// 而真正下发给 pip 的是**并集**。每次调用重新拼一份（10 个字符串，可忽略），
/// 换来的是「加包时不会漏掉某条路径」。
fn basic_install_pkgs() -> Vec<&'static str> {
    let mut v: Vec<&'static str> = PY_BASIC_PKGS.to_vec();
    v.extend_from_slice(&PY_BRIDGE_PKGS);
    v
}

/// 官方安装包的体积粗筛（真机 3.14.7 amd64 ≈ 32MB）。真正的完整性判断在下面那次
/// SHA-256 比对，这里只是防「截断的下载 / 一个 HTML 错误页被当成安装包」。
const PY_INSTALLER_MIN_BYTES: u64 = 5 * 1024 * 1024;
const PY_INSTALLER_MAX_BYTES: u64 = 250 * 1024 * 1024;

/// 首选项里的 Python 状态（只读；打开设置页、语言切换时各查一次）
#[tauri::command]
pub async fn python_status() -> Result<PythonStatus, String> {
    // 探测要起 1~N 个子进程（每个候选跑一次 `--version`，包探测上限 60 秒）。
    // 直接在 async 命令里跑会**独占 async_runtime 的一个 worker** 最长一分钟，
    // 期间其它异步命令排队；python 卡住（损坏安装 / 网络盘）时用户一开设置页
    // 整条命令通道都会变慢 —— 所以下到阻塞线程池里去。
    tauri::async_runtime::spawn_blocking(python_status_blocking)
        .await
        .map_err(|e| e.to_string())
}

fn python_status_blocking() -> PythonStatus {
    let none = PythonStatus {
        found: false,
        path: String::new(),
        version: String::new(),
        basic_ok: false,
        extra_ok: false,
    };
    let Some(py) = detect::find_python() else {
        return none;
    };
    let path = py.program.to_string_lossy().to_string();
    let version = py.version().unwrap_or_default();
    let (basic_ok, extra_ok) = probe_python_packages(&py);
    PythonStatus { found: true, path, version, basic_ok, extra_ok }
}

/// 用 `importlib.util.find_spec` 探两组包（比 `pip list` 慢一点但**说真话**：
/// 装了 import 不动一样算没装）。探测失败（没有这个 python、脚本写错、超时）
/// 返回 (false, false) = 「两组都没装」，状态行照常显示而不是报错 ——
/// 这是首选项里的一行状态，不该因为一次探测失败弹错误。
///
/// 输出带固定前缀 `__PYSUM__`：**全部装齐时 miss 是空串、打印出来就是一行空白**，
/// 没有这个前缀就没法区分「探测成功且全装了」与「脚本什么都没打印」，
/// 后者会被当成「全都装好了」——恰恰是最需要发现的那个状态。
fn probe_python_packages(py: &detect::PythonExe) -> (bool, bool) {
    let code = format!(
        "import importlib.util as u\n\
         mods = ('{b} {e}').split()\n\
         miss = []\n\
         for m in mods:\n\
         \x20   try:\n\
         \x20       if u.find_spec(m) is None:\n\
         \x20           miss.append(m)\n\
         \x20   except Exception:\n\
         \x20       miss.append(m)\n\
         print('__PYSUM__' + ','.join(miss))",
        b = PY_BASIC_MODULES,
        e = PY_EXTRA_MODULES,
    );
    let args = py.full_args(&["-c", code.as_str()]);
    let Ok((true, out)) =
        run_cmd_capture(&py.program.to_string_lossy(), &args, "", Duration::from_secs(60))
    else {
        return (false, false);
    };
    // 找带前缀的那一行（脚本只打印它；万一 python 先吐了别的告警也不受影响）
    let Some(line) = out.lines().map(str::trim).find(|l| l.starts_with("__PYSUM__")) else {
        return (false, false);
    };
    let miss: Vec<&str> = line["__PYSUM__".len()..]
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    let missing = |modules: &str| modules.split_whitespace().any(|m| miss.contains(&m));
    (!missing(PY_BASIC_MODULES), !missing(PY_EXTRA_MODULES))
}

/// 桥接运行时（`dsh-python-bridge` 那个 pip 包）在本机装没装。
///
/// 桥接状态机里的 `python_ok` 以前只看「有没有 Python 解释器」，于是
/// **卸载办公包之后**状态行会说「Python 库已装好，但能力桥接代码还没有部署」——
/// 库其实也被卸了（`dsh-python-bridge` 在卸载清单里）。判据换成「桥接运行时
/// 还在不在」就准了：运行时没了 = 桥接确实没装。
///
/// 只查**一个**模块，脚本很短，跑得也快。
pub(crate) fn bridge_runtime_present(py: &detect::PythonExe) -> bool {
    let code = "import importlib.util as u\n\
                print('__BR__' + ('1' if u.find_spec('dsh_bridge') else '0'))";
    // `code` 本身就是 `&str`，直接传；写成 `code.as_str()` 会调到 `&str::as_str()`
    // —— 那是 nightly-only 的 unstable feature（`str_as_str`，E0658）。
    // 上一行 `probe_python_packages` 里同名变量是 `format!` 产出的 `String`，
    // 那里 `.as_str()` 是稳定的 `String::as_str`，两者不能照抄。
    let args = py.full_args(&["-c", code]);
    let Ok((true, out)) =
        run_cmd_capture(&py.program.to_string_lossy(), &args, "", Duration::from_secs(60))
    else {
        return false;
    };
    out.lines()
        .map(str::trim)
        .find(|l| l.starts_with("__BR__"))
        .map(|l| l.trim_start_matches("__BR__") == "1")
        .unwrap_or(false)
}

/// 「基本安装」按钮：确保本机有可用的 Python（**已装且够新就跳过本体**），
/// 再装办公文档读写那 8 个包。
///
/// `dir` = 首选项里填的自定义安装位置；空 = Python 官方默认（per-user，不弹 UAC）。
#[tauri::command]
pub async fn setup_install_python(app: AppHandle, dir: Option<String>) -> Result<(), String> {
    // 参数名刻意用单词 `dir`（与 setup_install_node 同一条理由）：多词名会被
    // Tauri 的 camelCase/snake_case 转换绕晕，`Option<String>` 会**静默**变成 None ——
    // 表现为「用户填了安装位置却装进了默认目录」，比直接报错难查得多。
    let target = config::validate_python_install_dir(dir.as_deref().unwrap_or(""))?;
    spawn_python_task(app, "python", move |a| {
        python_basic_install_blocking(a, target.as_deref())
    })
}

/// 「数据分析扩展包」按钮：在基本包之上再装 5 个（先要有 Python，否则直接给出明确提示）。
#[tauri::command]
pub async fn setup_install_python_extra(app: AppHandle) -> Result<(), String> {
    spawn_python_task(app, "python-extra", |a| {
        let py = detect::find_python().ok_or_else(|| i18n::t("setup_py_missing").to_string())?;
        let list = PY_EXTRA_PKGS.join(" ");
        setup_progress(a, "install", &i18n::fmt("setup_py_pip_start", &[&list]));
        pip_install_blocking(a, &py, &PY_EXTRA_PKGS)
    })
}

/// 「卸载数据分析扩展包」按钮：只卸扩展包的三个包（pandas / python-dateutil / tzdata），
/// **不动 numpy、不动办公包、不动桥接**。
///
/// **numpy 不在卸载名单里**：它是裸 `markitdown` 的硬依赖（`magika → onnxruntime`
/// 需要它），缺了它 `import onnxruntime` 与裸 `import markitdown` 都会 ImportError，
/// 依赖图也会与实际安装不一致。详见 `PY_EXTRA_UNINSTALL_PKGS` 的说明。
///
/// 卸完之后 12 个工具**仍在**（它们是桥接插件提供的，与 pandas 无关），
/// 只是 `execute_python_sandbox` 里跑 pandas 会得到一句「该模块在沙箱白名单内，
/// 但当前 Python 环境里没装」——那是设计好的降级，不是故障。
///
/// 桥接插件**不动**是刻意的：数据分析能力正是这条沙箱路径提供的，
/// 把它一起卸掉等于连同「用沙箱跑 pandas」这条路一起取消。
///
/// 卸完会**真跑一次健康检查**（走桥接真实路径，见 [`python_extra_health_check`]）：
/// 确认 numpy 这条链没被误伤，而不是只看 pip 返回了成功。
#[tauri::command]
pub async fn setup_uninstall_python_extra(app: AppHandle) -> Result<(), String> {
    spawn_python_task(app, "python-extra", |a| {
        let py = detect::find_python().ok_or_else(|| i18n::t("setup_py_missing").to_string())?;
        let list = PY_EXTRA_UNINSTALL_PKGS.join(" ");
        setup_progress(a, "install", &i18n::fmt("setup_py_unpip_start", &[&list]));
        let pip_msg = pip_uninstall_blocking(a, &py, &PY_EXTRA_UNINSTALL_PKGS)?;
        // numpy 是硬依赖，卸完必须当场确认「导入链没断」，不能只看 pip 成功。
        python_extra_health_check(a, &py)?;
        Ok(pip_msg)
    })
}

/// 「卸载办公包」按钮：摘桥接插件 → 删桥接代码 → 卸 13 个包（办公库 + 桥接运行时）。
///
/// **Python 本体不卸** —— 那要留给系统自己的软件管理机制（用户明确定的要求）。
///
/// 顺序是有讲究的：**先摘插件再卸包**。反过来会有一个窗口期，
/// 插件还在 profile 里（DSH 随时可能加载它），而它依赖的库已经被删了 ——
/// 桥接进程起来就 import 失败。摘掉插件之后，桥接就不会再被加载，
/// 这时卸包才是安全的。
#[tauri::command]
pub async fn setup_uninstall_python(app: AppHandle) -> Result<(), String> {
    spawn_python_task(app, "python", |a| {
        let py = detect::find_python().ok_or_else(|| i18n::t("setup_py_missing").to_string())?;
        // ① 桥接插件 + 释放出来的代码
        setup_progress(a, "install", i18n::t("setup_py_uninstall_bridge"));
        let bridge_notes = py_bridge::uninstall_bundle(a)?;
        // ② 办公库 + 桥接运行时（dsh-python-bridge 是 pip 装的运行时，与代码目录是两回事）
        let pkgs = basic_install_pkgs();
        setup_progress(a, "install", &i18n::fmt("setup_py_unpip_start", &[&pkgs.join(" ")]));
        let pip_msg = pip_uninstall_blocking(a, &py, &pkgs)?;
        Ok(format!("{bridge_notes}\n{pip_msg}"))
    })
}

/// `python -m pip uninstall -y <包...>`：逐行把 pip 的输出送到 `python-log`。
///
/// 与 `pip_install_blocking` 的区别只有两点：**子命令是 uninstall**、**带 `-y`**
/// （否则 pip 会逐个包问「Proceed (Y/n)?」，在无 stdin 的后台任务里必然卡死）。
///
/// `pip uninstall` **只删点名的包，不动依赖** —— 这正是我们要的：
/// 卸办公包不该顺手带走用户自己装的别的东西；那些包会变成孤儿，
/// 要清理得由用户自己决定（`pip autoremove` 会连用户装的一起删，风险太大）。
fn pip_uninstall_blocking(
    app: &AppHandle,
    py: &detect::PythonExe,
    pkgs: &[&str],
) -> Result<String, String> {
    let mut args = py.full_args(&["-m", "pip", "uninstall", "-y"]);
    args.extend(pkgs.iter().map(|s| (*s).to_string()));
    // TODO(toolchain): 切到 toolchain::spawn（pip 卸载走系统/受管解释器，v1 保持原样）
    let ok = run_cmd_streaming(
        app,
        &py.program.to_string_lossy(),
        &args,
        Duration::from_secs(30 * 60),
    )?;
    if !ok {
        return Err(i18n::fmt("setup_py_pip_fail", &[&pkgs.join(" ")]));
    }
    let msg = i18n::fmt("setup_py_unpip_ok", &[&pkgs.join(" ")]);
    setup_progress(app, "install", &msg);
    Ok(msg)
}

/// 卸载扩展包后的**真跑健康检查**：导入 `markitdown_tools` 并调用它的 `_converter()`。
///
/// 判据刻意**不是**裸 `python -c "import markitdown"`：裸导入在部分 Python 3.14 /
/// Windows 机器上会因 onnxruntime 原生扩展自身的初始化问题直接崩进程（0xC0000005，
/// try/except 拦不住），拿它当判据会把「环境其实正常」误报成「环境坏了」。
/// `markitdown_tools` 在 import markitdown **之前**装了 magika 占位
/// （`_install_magika_stub()`，见 `resources/py-bridge/markitdown_tools.py`），
/// 这正是桥接每次转换真实走的路径 —— 它导入得通、`_converter()` 能拿到
/// `MarkItDown`，才说明 `numpy → onnxruntime → magika → markitdown` 这条链没被
/// 卸载动作拆断。
///
/// 做法：把 py-bridge 目录放进 `PYTHONPATH`，跑一段只打印 `__MD_OK__` /
/// `__MD_FAIL__<原因>` 的脚本，取输出首行标记。超时 90s；**失败不 panic**，
/// 返回一句带原因的 `Err`，由调用方如实上报（进度区一行 + 错误串）。
fn python_extra_health_check(app: &AppHandle, py: &detect::PythonExe) -> Result<(), String> {
    let bridge = crate::py_bridge::bridge_dir(&crate::config::config_dir(app));
    let code = "import markitdown_tools as m; \
print('__MD_OK__' if m._converter() is not None else '__MD_FAIL__' + str(m._CONVERTER_ERROR))";
    let args = py.full_args(&["-c", code]);

    let mut cmd = command_for(py.program.to_string_lossy().as_ref(), &args)?;
    // 模块查找交给 PYTHONPATH（与桥接 bundle 的 index.js 同一条路径）。
    cmd.env("PYTHONPATH", &bridge);
    apply_no_window(&mut cmd);
    cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| {
        i18n::fmt("setup_py_health_spawn", &[&e.to_string()])
    })?;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let started = Instant::now();
    let (out, err) = loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                let out = decode_console_output(&drain_pipe(&mut stdout));
                let err = decode_console_output(&drain_pipe(&mut stderr));
                break (out, err);
            }
            Ok(None) => {
                if started.elapsed() >= Duration::from_secs(90) {
                    let _ = child.kill();
                    let _ = drain_pipe(&mut stdout);
                    let _ = drain_pipe(&mut stderr);
                    let _ = child.wait();
                    break (String::new(), i18n::t("setup_py_health_timeout").to_string());
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => break (String::new(), e.to_string()),
        }
    };

    // 找带标记的那一行（脚本只打印它；万一解释器先吐了别的告警也不受影响）
    let Some(line) = out
        .lines()
        .map(str::trim)
        .find(|l| l.starts_with("__MD_OK__") || l.starts_with("__MD_FAIL__"))
    else {
        let detail = if out.trim().is_empty() { err.trim() } else { out.trim() };
        return Err(i18n::fmt("setup_py_health_fail", &[&detail]));
    };

    if line.starts_with("__MD_OK__") {
        setup_progress(app, "verify", i18n::t("setup_py_health_ok"));
        return Ok(());
    }
    let reason = line.strip_prefix("__MD_FAIL__").unwrap_or(line).trim();
    let reason = if reason.is_empty() { err.trim() } else { reason };
    Err(i18n::fmt("setup_py_health_fail", &[&reason]))
}

/// 抢 `setup_busy` → 开线程跑安装 → 统一回传 `setup-result` → **无论如何释放 busy**。
/// 两颗按钮共用这一条收尾：busy 忘了复位会让设置页永久卡在「安装中」。
fn spawn_python_task(
    app: AppHandle,
    target: &'static str,
    work: impl FnOnce(&AppHandle) -> Result<String, String> + Send + 'static,
) -> Result<(), String> {
    if app.state::<AppState>().setup_busy.swap(true, Ordering::SeqCst) {
        return Err(i18n::t("err_setup_busy").to_string());
    }
    let app2 = app.clone();
    std::thread::spawn(move || {
        // panic 也必须走完收尾：`work` 一旦 unwind，下面的 emit 与 busy 复位就都不会执行，
        // 前端两颗按钮会**永久**停在「安装中」（只能重启程序）。catch_unwind 把 panic
        // 变成一次普通失败回传，界面照常复位、状态照常释放。
        //
        // panic 的原因还得落盘 —— GUI 程序（windows_subsystem="windows"）没有 stderr，
        // 不写进 desktop.log 就等于丢了，setup_py_panicked 那句「详情见 desktop.log」
        // 也就成了空话。这里只**算**出原因（&str / String 两种常见 payload），
        // 记日志放进下面统一的收尾兜底里去做：记日志本身也可能 panic（文件被占用…），
        // 放在兜底里才不会把这次保护绕过去。
        let mut panic_detail: Option<String> = None;
        let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(&app2)))
            .unwrap_or_else(|payload| {
                panic_detail = Some(
                    payload
                        .downcast_ref::<&str>()
                        .map(|s| (*s).to_string())
                        .or_else(|| payload.downcast_ref::<String>().cloned())
                        .unwrap_or_else(|| "non-string panic payload".to_string()),
                );
                Err(i18n::t("setup_py_panicked").to_string())
            });
        let (ok, msg) = match outcome {
            Ok(m) => (true, m),
            Err(e) => (false, e),
        };
        // 收尾本身也兜一层：记日志 / 发事件那一步要是再 panic（日志文件被占用、
        // 某把锁被毒化…），最下面那句 busy 复位就永远不会执行 —— 那才是真正的卡死。
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if let Some(detail) = &panic_detail {
                logger::append_line(
                    &logger::desktop_log_path(&app2),
                    &format!("[setup] Python setup panicked: {detail}"),
                );
            }
            logger::append_line(
                &logger::desktop_log_path(&app2),
                &i18n::fmt(
                    "setup_py_result_line",
                    &[
                        &i18n::t(if ok { "setup_word_ok" } else { "setup_word_fail" }),
                        &msg,
                    ],
                ),
            );
            let _ = app2.emit(
                "setup-result",
                SetupResult { target: target.to_string(), success: ok, message: msg },
            );
        }));
        app2.state::<AppState>().setup_busy.store(false, Ordering::SeqCst);
    });
    Ok(())
}

/// 基本安装的主体：本体（缺才装）→ 办公文档 + markitdown → 桥接包（释放）→ 注册激活。
fn python_basic_install_blocking(
    app: &AppHandle,
    install_dir: Option<&str>,
) -> Result<String, String> {
    setup_progress(app, "install", i18n::t("setup_py_detect"));
    let py = match detect::find_python() {
        Some(py) => {
            // 已有可用的 Python（≥ detect::PYTHON_MIN_VERSION，即 3.10）就跳过本体 ——
            // 再装一份只会留下两个解释器、两份 PATH，而用户也说不清到底用的是哪个。
            // 「够新」由 find_python 内部的 python_version_usable 把关：3.8/3.9 会被
            // 判成「没有可用 Python」，于是走下面装新本体那条路（日志里会说明原因）。
            let line = i18n::fmt(
                "setup_py_skip",
                &[
                    &py.version().unwrap_or_default(),
                    &py.program.to_string_lossy().to_string(),
                ],
            );
            setup_progress(app, "install", &line);
            py
        }
        None => {
            install_python_official(app, install_dir)?;
            detect::find_python().ok_or_else(|| i18n::t("setup_py_missing").to_string())?
        }
    };
    let pkgs = basic_install_pkgs();
    setup_progress(app, "install", &i18n::fmt("setup_py_pip_start", &[&pkgs.join(" ")]));
    pip_install_blocking(app, &py, &pkgs)?;

    // pip 成功之后才是桥接：先释放代码，再尝试就地激活。失败**不回滚 pip**
    // （那只会把已经装好的库也变成「没装」），而是降级成「待激活」标记 + 一句人话，
    // 用户下次进入 DSH 时会自动补上（见 py_bridge::activate_pending 的时序纪律）。
    let notes = py_bridge::deploy_after_install(app, &py)?;
    Ok(notes)
}

/// `python -m pip install <包...>`：逐行把 pip 的输出送到 `python-log`（进度区里看得见），
/// 结果也照实回一句。
fn pip_install_blocking(
    app: &AppHandle,
    py: &detect::PythonExe,
    pkgs: &[&str],
) -> Result<String, String> {
    let mut args = py.full_args(&["-m", "pip", "install"]);
    args.extend(pkgs.iter().map(|s| (*s).to_string()));
    // pip 装 numpy / pandas 这类要编译或拉大量依赖时几分钟很常见，给足余量
    let ok = run_cmd_streaming(
        app,
        &py.program.to_string_lossy(),
        &args,
        Duration::from_secs(30 * 60),
    )?;
    if !ok {
        return Err(i18n::fmt("setup_py_pip_fail", &[&pkgs.join(" ")]));
    }
    let msg = i18n::fmt("setup_py_pip_ok", &[&pkgs.join(" ")]);
    setup_progress(app, "install", &msg);
    Ok(msg)
}

/// 跑一条命令，把输出**逐行**推给前端（`python-log` 事件）+ desktop.log。
/// 返回 `Ok(退出码 0?)`；spawn / 超时 / 等待失败才是 Err。
///
/// 为什么不复用 `spawn_log_reader`：那条路把行流转发到「日志」模态框的事件上，
/// 而这里的行必须落在设置页的进度区里。pip 失败时**看得见最后一屏**是最有用的诊断，
/// 所以输出不能攒到结束才一次性给。
fn run_cmd_streaming(
    app: &AppHandle,
    program: &str,
    args: &[String],
    timeout: Duration,
) -> Result<bool, String> {
    use std::sync::mpsc;

    let mut cmd = command_for(program, args)?;
    apply_no_window(&mut cmd);
    cmd.env("PATH", detect::child_path_for(&[program]));
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| i18n::fmt("err_cmd_spawn", &[&program.to_string(), &e.to_string()]))?;

    // 两个管道各开一个读线程：只读一侧会让另一侧填满管道、子进程跟着卡死
    let (tx, rx) = mpsc::channel::<String>();
    if let Some(pipe) = child.stdout.take() {
        pump_lines(tx.clone(), pipe);
    }
    if let Some(pipe) = child.stderr.take() {
        pump_lines(tx.clone(), pipe);
    }
    drop(tx); // 主线程不持有 sender：读者线程都结束即 Disconnected

    let mut status: Option<std::process::ExitStatus> = None;
    let started = Instant::now();
    loop {
        while let Ok(line) = rx.try_recv() {
            python_log_line(app, &line);
        }
        match child.try_wait() {
            Ok(Some(st)) => status = Some(st),
            Ok(None) => {}
            Err(e) => return Err(i18n::fmt("err_cmd_wait", &[&e.to_string()])),
        }
        if status.is_some() {
            break;
        }
        if started.elapsed() >= timeout {
            let _ = child.kill();
            let _ = child.wait();
            return Err(i18n::fmt("err_cmd_timeout", &[&timeout.as_secs()]));
        }
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(line) => python_log_line(app, &line),
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            // 读者都退出了、子进程还没退出：稍等再查，别在这儿空转成忙等
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                std::thread::sleep(Duration::from_millis(100))
            }
        }
    }
    // 退出后把管道里剩下的行收干净（读者遇到 EOF 会自行结束，5 秒兜底防挂）
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        match rx.recv_timeout(Duration::from_millis(200)) {
            Ok(line) => python_log_line(app, &line),
            Err(_) => break,
        }
    }
    Ok(status.map(|s| s.success()).unwrap_or(false))
}

/// 读一条管道到 EOF：非空行逐行发给调用方（去行尾换行，跳过纯空白行）。
fn pump_lines<R: std::io::Read + Send + 'static>(
    tx: std::sync::mpsc::Sender<String>,
    pipe: R,
) {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(pipe);
        loop {
            let mut raw = Vec::new();
            match reader.read_until(b'\n', &mut raw) {
                Ok(0) => break,
                Ok(_) => {}
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
            while matches!(raw.last(), Some(b'\n') | Some(b'\r')) {
                raw.pop();
            }
            if raw.iter().all(|b| b.is_ascii_whitespace()) {
                continue;
            }
            if tx.send(decode_console_output(&raw)).is_err() {
                break;
            }
        }
    });
}

/// 把一行输出同时送到两处：desktop.log 与前端 `python-log` 事件。
/// `secret::redact` 跟 `spawn_log_reader` 同一道规矩：token / 授权头在日志里必须先打码。
fn python_log_line(app: &AppHandle, line: &str) {
    let shown = crate::secret::redact(line);
    logger::append_line(&logger::desktop_log_path(app), &shown);
    let _ = app.emit(
        "python-log",
        LogEvent { stream: "python".to_string(), line: shown },
    );
}

/// 「Python 本体」安装：解析最新稳定版 → 官方发布页取 SHA-256 → 下载 → 比对 →
/// 官方安装程序 → 落点核对。私有临时目录由外层负责删除（成功失败都删）。
///
/// 跨运行缓存见 `install_python_verified`：命中只省下载，三道校验照跑。
fn install_python_official(
    app: &AppHandle,
    install_dir: Option<&str>,
) -> Result<String, String> {
    let dir = create_private_temp_dir("py")?;
    let out = install_python_verified(&dir, app, install_dir);
    let _ = std::fs::remove_dir_all(&dir);
    out
}

// ---------- Python 安装包的跨运行缓存（照 office.rs 的 OnlyOffice 缓存实现，但按版本区分） ----------
//
// 与 OnlyOffice 同一套缓存根目录（`installer_cache_base`），子目录换成 `dsh-python\`，
// 文件名**带版本号**：`dsh-python\python-<版本>-amd64.exe`。
// Python 按版本发布，同一文件名在不同版本下是不同安装包，不能用单一固定文件名。

/// 纯函数：由缓存根目录 + 版本号构造 Python 安装包缓存路径。
///
/// 抽出来是为了单测能直接断言「版本号进了路径」—— 同一根目录下不同版本互不影响。
fn python_installer_cache_path_from(base: &Path, version: &str) -> PathBuf {
    base
        .join("dsh-python")
        .join(detect::python_installer_file_name_for(version))
}

/// Python 安装包缓存路径：与 OnlyOffice 共用缓存根，子目录 `dsh-python\`，文件名带版本号。
fn python_installer_cache_path(app: &AppHandle, version: &str) -> PathBuf {
    python_installer_cache_path_from(&crate::office::installer_cache_base(app), version)
}

/// 缓存命中判据 = **体积区间 + SHA-256 == 本次官方哈希**。
///
/// **与 OnlyOffice 的关键差异**：OnlyOffice 的期望哈希是编译期常量，所以命中判据就是
/// 「字节数 + 固定哈希」；Python 安装包的期望哈希必须**联网从官方发布页取**
/// （见 `fetch_python_installer_sha256`，取不到直接中止安装）。缓存里放的是上一轮
/// 下载并通过三道校验的那一份，它是否还能用，只能拿**本轮**的官方哈希比 ——
/// 所以这里比的是 `expected_sha` 而不是编译期常量。
///
/// 任何一步不满足都算不命中：文件不在、体积越界、哈希读不出来或与期望不符。
fn python_installer_cache_hit(cache: &Path, expected_sha: &str) -> bool {
    let Ok(meta) = std::fs::metadata(cache) else {
        return false;
    };
    if meta.len() < PY_INSTALLER_MIN_BYTES || meta.len() > PY_INSTALLER_MAX_BYTES {
        return false;
    }
    match sha256_hex_of(cache, PY_INSTALLER_MAX_BYTES) {
        Ok(actual) => actual == expected_sha,
        Err(_) => false,
    }
}

/// 把通过校验的安装包写入缓存：先写 `.partial` 再原子改名，半份文件不会被下一次
/// 当成命中（命中另有 SHA-256 判据，这里只是双保险）。
///
/// 返回是否写成功。**失败不 panic** —— 缓存是优化不是正确性依赖，调用方只记日志，
/// 绝不能让安装因此失败（只读盘 / 权限不足时降级为不缓存）。
fn store_python_installer_cache(cache: &Path, installer: &Path) -> bool {
    let Some(dir) = cache.parent() else {
        return false;
    };
    if std::fs::create_dir_all(dir).is_err() {
        return false;
    }
    let tmp = cache.with_extension("partial");
    let _ = std::fs::remove_file(&tmp);
    if std::fs::copy(installer, &tmp).is_ok() && std::fs::rename(&tmp, cache).is_ok() {
        return true;
    }
    let _ = std::fs::remove_file(&tmp);
    false
}

/// 三道校验都过了之后，把安装包留一份进跨运行缓存，下次安装 0 下载。
/// **失败只记日志**，不影响本次安装。
fn cache_python_installer(app: &AppHandle, installer: &Path, version: &str, expected_sha: &str) {
    let cache = python_installer_cache_path(app, version);
    if python_installer_cache_hit(&cache, expected_sha) {
        return; // 已是同一份，无需重复写
    }
    if store_python_installer_cache(&cache, installer) {
        setup_progress(
            app,
            "download",
            &i18n::fmt(
                "setup_py_cache_saved",
                &[&version, &cache.display().to_string()],
            ),
        );
    } else {
        logger::append_line(
            &logger::desktop_log_path(app),
            &i18n::fmt("setup_py_cache_skip", &[&cache.display().to_string()]),
        );
    }
}

fn install_python_verified(
    dir: &Path,
    app: &AppHandle,
    install_dir: Option<&str>,
) -> Result<String, String> {
    // ① 最新稳定版：python.org 下载页上那句 `Download Python X.Y.Z`
    let mut probe_err = String::new();
    let mut version = match resolve_latest_python_version(dir, &mut probe_err) {
        Some(v) => {
            setup_progress(app, "download", &i18n::fmt("setup_py_resolved", &[&v]));
            v
        }
        None => {
            setup_progress(
                app,
                "download",
                &i18n::fmt(
                    "setup_py_resolve_fallback",
                    &[&probe_err, &detect::PYTHON_FALLBACK_VERSION.to_string()],
                ),
            );
            detect::PYTHON_FALLBACK_VERSION.to_string()
        }
    };

    // ①b 安装版本上限：markitdown 0.1.x 的 `Requires-Python` 是 `<3.15,>=3.10`
    //    （与 detect.rs 的 `PYTHON_MIN_VERSION` 注释同源）。装到 3.15+ 上时 pip 会把
    //    markitdown 解回未经验证的 0.0.2，连扩展包一起带进来 —— 所以越过 3.14 一律
    //    回退固定版本，进度区说明原因（见 detect.rs::PYTHON_MAX_MINOR）。
    if detect::python_install_version_cap(&version) == detect::PythonVersionCap::Exceeds {
        setup_progress(
            app,
            "download",
            &i18n::fmt(
                "setup_py_version_capped",
                &[&version, &detect::PYTHON_FALLBACK_VERSION.to_string()],
            ),
        );
        version = detect::PYTHON_FALLBACK_VERSION.to_string();
    }

    let file_name = detect::python_installer_file_name_for(&version);
    let url = detect::python_installer_url_for(&version);
    let dest = dir.join(&file_name);
    let page = detect::PYTHON_DOWNLOAD_PAGE.to_string();

    // ② 官方发布页上这个文件的 SHA-256 —— 拿不到就中止（不给「无校验安装」留退路，
    //    这也是 Node 那条路修过的坑：只看体积就执行 = 执行一个来路不明的 exe）
    let expected = fetch_python_installer_sha256(dir, &version, &file_name)?;

    // ②b 跨运行缓存：命中即复用，**但下面的体积与哈希校验一道都不省**（命中也必须跑完
    //    原有校验）。与 OnlyOffice 的固定哈希不同，Python 的期望哈希是本轮联网取到的，
    //    所以命中判据是「缓存文件的 SHA-256 == 本次官方哈希」；不命中（哈希不符 / 体积
    //    越界）就就地删除坏缓存，再走正常下载。缓存目录不可写时降级为不缓存。
    let cache = python_installer_cache_path(app, &version);
    if python_installer_cache_hit(&cache, &expected) {
        setup_progress(
            app,
            "download",
            &i18n::fmt("setup_py_cache_hit", &[&version, &cache.display().to_string()]),
        );
        crate::office::seed_installer_from_cache(&cache, &dest)?;
    } else {
        if cache.exists() {
            let _ = std::fs::remove_file(&cache);
            setup_progress(
                app,
                "download",
                &i18n::fmt("setup_py_cache_invalid", &[&version, &cache.display().to_string()]),
            );
        }
        // ③ 下载：curl 优先（实时进度），PowerShell 兜底
        setup_progress(app, "download", &i18n::fmt("setup_py_dl_start", &[&version, &url]));
        let mut last_err = i18n::t("setup_no_dl_tool").to_string();
        if !try_download_curl(&url, &dest, &mut last_err, Some(app), &page, &[]) {
            setup_progress(app, "download", &i18n::fmt("setup_curl_fallback", &[&last_err]));
            try_download_powershell(&url, &dest, &page, &[])?;
        }
    }

    // 体积粗筛（防截断、防把 HTML 错误页当安装包），真正的判断是接下来的哈希比对
    let meta = std::fs::metadata(&dest)
        .map_err(|_| i18n::fmt("setup_dl_missing", &[&dest.display().to_string(), &page]))?;
    if meta.len() < PY_INSTALLER_MIN_BYTES {
        return Err(i18n::fmt("setup_dl_incomplete", &[&meta.len(), &page]));
    }
    if meta.len() > PY_INSTALLER_MAX_BYTES {
        return Err(i18n::fmt(
            "setup_dl_too_large",
            &[&meta.len(), &PY_INSTALLER_MAX_BYTES],
        ));
    }

    // ④ 核心校验：不一致就中止（不安装、不重试、不降级为无校验）
    let actual = sha256_hex_of(&dest, PY_INSTALLER_MAX_BYTES)?;
    if actual != expected {
        return Err(i18n::fmt(
            "setup_py_hash_mismatch",
            &[&file_name, &expected, &actual],
        ));
    }
    setup_progress(app, "download", &i18n::fmt("setup_hash_ok", &[&version, &actual]));

    // ④b 三道校验都过了，把这份安装包留进跨运行缓存（先 `.partial` 再改名；
    //    入缓存失败只记日志，**不影响本次安装**）。
    cache_python_installer(app, &dest, &version, &expected);

    // ⑤ 启动官方安装程序。**安装页面要显示安装进程**（用户原话）→ `/passive`
    //    画出进度窗口但不需要逐页点击；这里再报一次我们正在做什么，免得窗口弹出时
    //    用户不知道是谁弹的。
    setup_progress(app, "install", i18n::t("setup_py_launch"));
    if let Some(d) = install_dir {
        // `&d` 而不是 `d`：i18n::fmt 收 &[&dyn Display]，&str 指向不定长的 str，
        // 要再取一层引用才 coerce 得过去（见 install_node_verified 里的同一段说明）
        setup_progress(app, "install", &i18n::fmt("setup_dir_using", &[&d]));
    }
    let code = run_python_installer(&dest, install_dir)?;
    let _ = std::fs::remove_file(&dest);

    // ⑥ 落点核对：Python 的属性名拼错同样可能被静默忽略，返回 0 ≠ 装到了指定位置
    detect::invalidate_cache();
    setup_progress(app, "verify", i18n::t("setup_py_verifying"));
    match code {
        0 | 3010 => {
            // 安装器只改了注册表里的 PATH，本进程环境还是启动时的旧快照 —— 不刷新，
            // 随后 `python -m pip` 可能解析到旧的（或 Store 别名的）那个解释器。
            let added = detect::refresh_process_path();
            if added > 0 {
                setup_progress(app, "verify", &i18n::fmt("setup_py_path_refreshed", &[&added]));
            }
            if let Some(d) = install_dir {
                // 与 Node 同一条：先把该目录并进本进程 PATH，再检测 —— 不依赖
                // 「安装器何时/是否把注册表 PATH 写成功」
                detect::prepend_process_path(Path::new(d));
            }
            if let Some(d) = install_dir {
                let Some(exe) = detect::python_exe_in_dir(Path::new(d)) else {
                    let detected = detect::find_python()
                        .map(|p| p.program.to_string_lossy().to_string())
                        .unwrap_or_else(|| i18n::t("setup_word_undetected").to_string());
                    return Err(i18n::fmt("setup_py_dir_mismatch", &[&d.to_string(), &detected]));
                };
                let py = detect::PythonExe { program: exe, prefix: Vec::new() };
                let ver = py.version().unwrap_or_default();
                let path = py.program.to_string_lossy().to_string();
                setup_progress(app, "verify", &i18n::fmt("setup_py_detected", &[&path, &ver]));
                return Ok(format!("{} {}", path, ver));
            }
            match detect::find_python() {
                Some(py) => {
                    let path = py.program.to_string_lossy().to_string();
                    let ver = py.version().unwrap_or_default();
                    setup_progress(
                        app,
                        "verify",
                        &i18n::fmt("setup_py_detected", &[&path, &ver]),
                    );
                    Ok(format!("{} {}", path, ver))
                }
                None => Err(i18n::fmt(
                    "setup_py_not_detected",
                    &[&code, &page],
                )),
            }
        }
        // 只有 0 / 3010 算成功。1602（ERROR_INSTALL_USEREXIT）与 1639
        // （ERROR_INVALID_COMMAND_LINE）是 Windows 安装器家族通用的错误码，出现时
        // 给一句更有指向性的文案；**其余任何码一律落到下面的通用分支**（带退出码），
        // 不猜含义 —— 猜错比直说「失败，退出码 X」更难排查。
        1602 => Err(i18n::t("setup_py_cancelled").to_string()),
        1639 => Err(i18n::t("setup_py_bad_cmdline").to_string()),
        c => Err(i18n::fmt("setup_py_fail_code", &[&c])),
    }
}

/// 从 python.org 下载页解析「最新稳定版」版本号（如 `3.14.7`）。
/// 下载失败 / 页面改版都返回 None，由调用方回退固定版本 —— 与 resolve_latest_lts_version 同一策略。
fn resolve_latest_python_version(dir: &Path, last_err: &mut String) -> Option<String> {
    let url = detect::PYTHON_DOWNLOAD_PAGE;
    let dest = dir.join("python-downloads.html");

    let mut curl_err = String::new();
    let downloaded = try_download_curl(url, &dest, &mut curl_err, None, url, &[])
        || try_download_powershell(url, &dest, url, &[]).is_ok();
    if !downloaded {
        *last_err = if curl_err.trim().is_empty() {
            i18n::t("setup_no_dl_tool").to_string()
        } else {
            curl_err
        };
        return None;
    }
    // 按文本读回（认得出裸 gzip、坏字节走 lossy，见 decode_download_bytes）。
    // 解不出来必须如实记账：否则「页面改版了」和「内容没解压」会说成同一句话，
    // 而这两件事的排查方向是相反的。
    let html = match read_download_text(&dest) {
        Ok(s) => s,
        Err(e) => {
            let _ = std::fs::remove_file(&dest);
            *last_err = e;
            return None;
        }
    };
    let _ = std::fs::remove_file(&dest);

    match find_python_version_in_downloads_page(&html) {
        Some(v) => Some(v),
        None => {
            *last_err = i18n::t("setup_py_no_version_entry").to_string();
            None
        }
    }
}

/// 在 python.org 下载页里找 `Download Python X.Y.Z`（首屏那个按钮），返回版本号。
/// 纯函数 —— 页面改版时靠 tests 里的样例第一时间发现，而不是让用户去猜安装为什么失败。
fn find_python_version_in_downloads_page(html: &str) -> Option<String> {
    const MARKER: &str = "Download Python ";
    let mut from = 0usize;
    while let Some(rel) = html.get(from..).and_then(|s| s.find(MARKER)) {
        let start = from + rel + MARKER.len();
        let rest = &html[start..];
        if let Some(v) = take_leading_version(rest) {
            if detect::is_safe_python_version(&v) {
                return Some(v);
            }
        }
        from = start;
    }
    None
}

/// 取字符串开头那段 `X.Y.Z`：必须**恰好三段**、每段纯数字，且紧跟的字符不能是
/// 字母数字（挡住 `3.15.0rc1` 这类预发布后缀）。少于三段的一律不要 —— `3.15 pre`
/// 这种残缺值拼出来的 URL 必然 404，宁可走回退版本。
fn take_leading_version(s: &str) -> Option<String> {
    let end = s
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(s.len());
    let raw = s[..end].trim_end_matches('.');
    if s[end..]
        .chars()
        .next()
        .map(|c| c.is_ascii_alphanumeric())
        .unwrap_or(false)
    {
        return None;
    }
    let mut parts = 0usize;
    for p in raw.split('.') {
        if p.is_empty() || !p.chars().all(|c| c.is_ascii_digit()) {
            return None;
        }
        parts += 1;
    }
    if parts != 3 {
        return None;
    }
    Some(raw.to_string())
}

/// 取官方发布页表格里 `file_name` 那一行的 SHA-256。
/// python.org **不发布** SHASUMS256.txt 之类的清单文件（只有发布页 HTML 里每个文件
/// 自己那行挂着哈希），所以只能抓页面解析；解析不到一律中止。
fn fetch_python_installer_sha256(
    dir: &Path,
    version: &str,
    file_name: &str,
) -> Result<String, String> {
    if !detect::is_safe_python_version(version) {
        return Err(i18n::fmt("setup_py_bad_version", &[&version]));
    }
    let page = detect::python_release_page_url_for(version);
    let dest = dir.join("python-release.html");

    let mut curl_err = String::new();
    let mut ps_err = String::new();
    let mut downloaded =
        try_download_curl(&page, &dest, &mut curl_err, None, detect::PYTHON_DOWNLOAD_PAGE, &[]);
    // curl 会把「响应没声明压缩却塞来 gzip」的字节原样落盘（`--compressed` 只认响应头），
    // 这种文件读文本必炸 —— 先按魔数认出来，**当失败处理**，交给下面的 PowerShell
    // 兜底重取一次（Invoke-WebRequest 自己声明并解开压缩，通常能拿回明文）。
    if downloaded && file_starts_with_gzip(&dest) {
        downloaded = false;
    }
    if !downloaded {
        match try_download_powershell(&page, &dest, detect::PYTHON_DOWNLOAD_PAGE, &[]) {
            Ok(()) => downloaded = true,
            Err(e) => ps_err = e,
        }
    }
    if !downloaded {
        // 错误优先给 curl 的（最具体）；gzip 那条路上 curl 是「成功」的，此时
        // curl_err 是空的，就用 PowerShell 的失败原因；两条都没有才落到「没下载工具」。
        let detail = if !curl_err.trim().is_empty() {
            curl_err
        } else if !ps_err.trim().is_empty() {
            ps_err
        } else {
            i18n::t("setup_no_dl_tool").to_string()
        };
        return Err(i18n::fmt("setup_py_hash_dl_fail", &[&detail, &page]));
    }
    // 按「文本」读回：认得出裸 gzip（给一句准确的话，而不是「不是 UTF-8」那种
    // 看着像网络坏了的错），个别坏字节走 lossy —— 见 decode_download_bytes。
    let html = read_download_text(&dest)
        .map_err(|e| i18n::fmt("setup_py_hash_dl_fail", &[&e, &page]))?;
    let _ = std::fs::remove_file(&dest);

    extract_sha256_for_file(&html, file_name)
        .ok_or_else(|| i18n::fmt("setup_py_hash_missing", &[&file_name, &page]))
}

/// 文件开头是不是 gzip 魔数 `1f 8b`。
/// 打不开 / 读不满两字节一律返回 false —— 那种情况交给 `read_download_text`
/// 报真正的读盘错误，这里抢答反而会把错误埋掉。
fn file_starts_with_gzip(path: &Path) -> bool {
    // `Read` 已在模块顶部 use（第 4 行），这里不再重复引入
    let mut head = [0u8; 2];
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    f.read_exact(&mut head).is_ok() && head == [0x1fu8, 0x8b]
}

/// 读回下载好的**文本**文件（发布页 HTML、SHASUMS 清单），解码规则见下。
fn read_download_text(dest: &Path) -> Result<String, String> {
    let bytes = std::fs::read(dest).map_err(|e| e.to_string())?;
    decode_download_bytes(&bytes)
}

/// 把下载到的字节按文本解出来。两道防线都来自真实故障：
///
/// 1. **裸 gzip**：python.org 的发布页（Fastly 缓存）在客户端压根没请求压缩时也回
///    `content-encoding: gzip`，curl 没带 `--compressed` 就把压缩字节存了下来，
///    `read_to_string` 随即抛「stream did not contain valid UTF-8」—— 用户照那句
///    提示去「检查网络」重试多少次都没用（内容其实完整，只是没解压；浏览器能打开
///    正是因为浏览器会按响应头解压）。这里认出 `1f 8b` 魔数，给一句准确的话。
/// 2. **lossy 解码**：页面里混进个别非 UTF-8 字节不该让整个安装中止。
///    这不放松任何安全性 —— 解出来的字符串只喂给哈希提取：凑不出恰好 64 位就在
///    下一关报「找不到哈希」，凑出来了也要与实下载文件的 SHA-256 比对，对不上
///    一律中止；而 U+FFFD 不是 ASCII，伪造不出 `<tr>` / `</tr>` / 十六进制串。
fn decode_download_bytes(bytes: &[u8]) -> Result<String, String> {
    if bytes.starts_with(&[0x1f, 0x8b]) {
        return Err(i18n::t("setup_gzip_undecoded").to_string());
    }
    Ok(String::from_utf8_lossy(bytes).into_owned())
}

/// 从发布页 HTML 里取出 `file_name` **所在表格行**的 64 位十六进制串（小写返回）。
///
/// 规则刻意保守，宁可返回 None 让调用方中止安装，也不要拿一个可疑的串去比对：
///   - 只在「某次出现确实落在 `<tr …> … </tr>` 之内」时才认（逐次出现试，
///     靠 `html[..idx]` 里最近的 `<tr` / `</tr>` 判定是否在行内）。页面在**表格之前**
///     的导航/正文里提到过这个文件名时，早期实现会把窗口开到**隔壁那一行**，
///     取到别的文件的哈希 —— 比对必然失败，还报成「下载可能被篡改」，比报错更糟；
///   - 行没闭合（页面改版成 div/ul 之类）就不猜，交给调用方报「页面可能已改版」；
///   - 行内文本**先剥标签再找**（见 `strip_html_tags`）：python.org 把哈希切成两段
///     `<span class="checksum-half">`、每 16 位再插一个 `<wbr>`，直接在原始 HTML 上
///     扫永远扫不到连续 64 位，会把「明明有哈希」报成「找不到哈希」；
///   - 只接受**恰好 64 个十六进制字符**的一段：短了不是 SHA-256，长了说明它属于别的东西。
fn extract_sha256_for_file(html: &str, file_name: &str) -> Option<String> {
    for (idx, _) in html.match_indices(file_name) {
        // 这次出现之前最近的行开/闭标记：`<tr` 在后 = 仍在这一行里
        let Some(open) = html[..idx].rfind("<tr") else {
            continue; // 一个表格都还没开始，说明它在正文里，不是哈希所在的行
        };
        if let Some(close) = html[..idx].rfind("</tr>") {
            if close > open {
                continue; // 已经闭合过了，这次出现在表格之外
            }
        }
        let rest = &html[idx..];
        let Some(end) = rest.find("</tr>") else {
            continue; // 行没闭合：不猜，宁可报「找不到哈希」
        };
        // python.org 把校验和**切碎了**再输出：两段 <span class="checksum-half">，
        // 每 16 位还插一个 <wbr>（防超宽长串撑破页面）——原始 HTML 里压根不存在
        // 连续的 64 位十六进制（整页搜得到 0 个）。先剥掉标签，行内文本才会重新
        // 拼回完整哈希；属性里的内容随标签一起消失，比在原始 HTML 上扫更干净。
        let plain = strip_html_tags(&rest[..end]);
        let chars: Vec<char> = plain.chars().collect();
        let mut i = 0usize;
        while i < chars.len() {
            if !chars[i].is_ascii_hexdigit() {
                i += 1;
                continue;
            }
            let start = i;
            while i < chars.len() && chars[i].is_ascii_hexdigit() {
                i += 1;
            }
            if i - start == 64 {
                return Some(chars[start..i].iter().collect::<String>().to_ascii_lowercase());
            }
        }
        // 这一行里没有 64 位串（说明这个文件名出现在没有哈希的行里）：继续看它的下一次出现
    }
    None
}

/// 去掉一段 HTML 里的标签，只留标签之间的文本，并按标签**是不是行内**决定要不要
/// 补一个空格当边界：
///
/// - **结构行外**（`td`/`th`/`tr`/`div`/`p`/`a`/`br`… 以及任何不认识的标签）→ 补空格。
///   不补会把相邻两格的文本直接粘起来，两个方向都出过事：
///   文件名 `…amd64.exe` 的词尾 `e` 与隔壁格 63 位的短串粘成**恰好 64 位**，会被当成
///   哈希接受（既有单测 `release_page_sha256_comes_from_the_files_own_row` 盯的就是这条）；
///   而单元格以 `31.7 MB` 结尾时，又会把哈希顶成 65 位而被拒 —— 真实页面这次是靠
///   HTML 缩进里的空白侥幸逃过的，不能赌。
/// - **行内**（`wbr`/`span`/`code`/`b`…）→ 直接消失。python.org 正是用 `<wbr>` 把
///   校验和切成四段、再套两层 `<span>`：补空格会把哈希切碎，删掉才拼得回。
///
/// 不认识的标签一律按边界处理：宁可多断一次也不断错方向 —— 断错顶多让提取返回 None
/// （调用方中止安装），而「该断没断」会拼出一个 64 位的假哈希去参与比对。
fn strip_html_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    let mut tag = String::new();
    for c in s.chars() {
        match c {
            '<' => {
                in_tag = true;
                tag.clear();
            }
            '>' if in_tag => {
                in_tag = false;
                if !is_inline_html_tag(&tag) {
                    out.push(' ');
                }
                tag.clear();
            }
            _ if in_tag => tag.push(c),
            _ => out.push(c),
        }
    }
    out
}

/// 标签是否行内（不该产生文本边界）。
///
/// 标签名取 `<…>` 里开头那段字母数字，去掉前导空白与闭合斜杠后小写比较。
/// 取不到名字（`<` 后面直接是标点、HTML 注释之类）返回 false = 按边界处理，
/// 理由见 `strip_html_tags` 的注释。
fn is_inline_html_tag(tag: &str) -> bool {
    let name: String = tag
        .trim_start()
        .trim_start_matches('/')
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    // 只列「纯排版」标签：它们要么出现在文本内部，要么**就长在校验和中间**（wbr）
    matches!(
        name.as_str(),
        "wbr" | "span"
            | "code"
            | "b"
            | "i"
            | "em"
            | "strong"
            | "u"
            | "s"
            | "small"
            | "sub"
            | "sup"
            | "font"
            | "tt"
            | "kbd"
            | "samp"
            | "var"
            | "cite"
            | "q"
            | "abbr"
            | "time"
            | "mark"
            | "big"
    )
}

/// 运行官方安装程序并等待退出，返回退出码。
///
/// 开关都取自 python.org 的公开文档：
///   - `/passive`             —— 画出进度窗口、不需要逐页点击（「安装页要显示安装进程」那一条）；
///   - `InstallAllUsers=0`    —— 装给当前用户，**不弹 UAC**（提权会让后台任务被弹窗卡住，
///                               而且首装向导的「默认用户场景」根本不需要管理员）；
///   - `PrependPath=1`        —— 把安装目录写进用户 PATH，装完在任何终端都能敲 python / pip；
///   - `Include_test=0`       —— 不装测试套件（体积大且用不上）；
///   - `TargetDir=<目录>`     —— 只在用户填了「安装位置」时传，留空就完全交给官方默认。
///
/// 注意与 msiexec 的区别：这里的值是**单个 argv 令牌**（`Command::arg` 直接给
/// `TargetDir=C:\...`），Python 安装程序按标准 argv 规则解析，带空格的路径由 Rust
/// 自动加引号包裹整个令牌即可还原 —— 不需要也不能用 msiexec 那套 `raw_arg` 拼法。
fn run_python_installer(installer: &Path, install_dir: Option<&str>) -> Result<i32, String> {
    let mut cmd = Command::new(installer);
    cmd.arg("/passive")
        .args(["InstallAllUsers=0", "PrependPath=1", "Include_test=0"]);
    if let Some(d) = install_dir {
        cmd.arg(format!("TargetDir={}", d));
    }
    apply_no_window(&mut cmd); // 只是不创建控制台窗口；安装程序本身是 GUI 程序
    let mut child = cmd.spawn().map_err(|e| {
        i18n::fmt(
            "setup_py_launch_fail",
            &[&e.to_string(), &detect::PYTHON_DOWNLOAD_PAGE.to_string()],
        )
    })?;

    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return Ok(st.code().unwrap_or(-1)),
            Ok(None) => {
                if started.elapsed() >= Duration::from_secs(30 * 60) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(i18n::t("setup_py_install_timeout").to_string());
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => return Err(i18n::fmt("setup_wait_exit_fail", &[&e.to_string()])),
        }
    }
}

// ---------- 官方安装包的完整性校验（MEDIUM-2 修复） ----------
//
// 原逻辑：抓 SHASUMS256.txt 只为读版本号；MSI 下载后只判断「体积 ≥ 10MB」就交给
// msiexec —— 于是中间人 / 镜像投毒 / 临时文件被替换，都会让攻击者的安装包
// 带着一个正经的 UAC 弹窗被执行。现在：先按**最终要装的版本**从官方 dist 目录取
// 清单里该文件的 SHA-256，比对通过才安装；拿不到清单或哈希不符一律中止
// （宁可不装，也绝不做无校验安装）。
//
// 为什么手写 SHA-256，而不是加依赖或调外部工具：
// - 只为算一次哈希就引入 sha2/ring 并不划算，而且要连带重新生成 Cargo.lock（需联网）；
// - certutil / Get-FileHash 会把安全性寄托在可被 PATH 劫持的外部程序 + 本地化文本
//   解析上（中文 Windows 的 certutil 输出行是本地化的），反而更脆。
// 代价是「手写密码学原语」这件事本身 —— 所以它的向量测试**必须**入库（安全审查 L-4）：
// 见本文件 tests 模块里的 sha256_fips180_4_standard_vectors / sha256_padding_boundaries
// / sha256_output_shape。以前那句「已按 FIPS 向量核对过」只写在注释里，任何人都可能
// 在不知情的情况下把它改坏而 CI 毫无感知；现在改坏会直接让 `cargo test --lib` 失败。
// 改这段实现时请先跑测试，不要凭「看起来等价」下结论。

/// SHA-256 轮常量（FIPS 180-4 §4.2.2：前 64 个质数立方根小数部分的前 32 位）
const SHA_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// 标准 SHA-256，返回 64 位小写十六进制。输入是一次性读入的整个文件（约 30MB）。
pub(crate) fn sha256_hex(data: &[u8]) -> String {
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a,
        0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];

    // 填充：追加 0x80、补零到「56 mod 64」，再拼 64 位大端比特长度
    let bit_len = (data.len() as u64) << 3;
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0x00);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    let mut w = [0u32; 64];
    for block in msg.chunks_exact(64) {
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[4 * i],
                block[4 * i + 1],
                block[4 * i + 2],
                block[4 * i + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let mut a = h[0];
        let mut b = h[1];
        let mut c = h[2];
        let mut d = h[3];
        let mut e = h[4];
        let mut f = h[5];
        let mut g = h[6];
        let mut hh = h[7];

        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut out = String::with_capacity(64);
    for x in h.iter() {
        out.push_str(&format!("{:08x}", x));
    }
    out
}

/// 临时目录名的随机后缀（安全审查 L-3）。
///
/// 优先用**系统 CSPRNG**（Windows 走 `BCryptGenRandom`，见 `secret::fill_random`）取 8 字节。
/// 原实现是 `纳秒 ^ pid ^ 计数` 再过一遍 xorshift64 —— 目的是防「同用户进程抢注同名目录 /
/// 预置符号链接」，但纳秒时间戳与 pid 对同机攻击者而言是可观测或可枚举的，其实猜得动；
/// 只是 `create_dir` 是排他创建、撞名只会让我们换个名字重试，才没被当成实际漏洞。
///
/// 拿不到系统随机源时退回原来那套。这不是「可以接受的降级」，而是**有明确上限的兜底**：
/// 该环境下撞名仍然得不了手（`create_private_temp_dir` 的排他创建 + 重试才是真正的防线），
/// 只是随机性变弱。也就是说本函数的返回值只需要「不易猜」，安全性并不建立在它上面。
fn random_temp_suffix(counter: u32) -> String {
    let mut bytes = [0u8; 8];
    if crate::secret::fill_random(&mut bytes) {
        // counter 只用来保证「同一次运行内多次重试不重名」；
        // 与未知的随机数异或不会削弱随机性（已知量与未知量异或，结果仍是未知量）。
        let n = u64::from_be_bytes(bytes) ^ ((counter as u64) << 1);
        return format!("{:016x}", n);
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mut x: u64 = nanos ^ ((std::process::id() as u64) << 32) ^ ((counter as u64) << 57);
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    format!("{:016x}", x)
}

/// 建一个一次性随机私有目录存放下载物（`tag` 只进目录名，用来让日志一眼看出是谁的：
/// `dsh-node-setup-*` / `dsh-py-setup-*`）。
/// 原来直接写 `%TEMP%\node-v<版本>-x64.msi`：文件名完全可预测，同用户进程可以
/// 抢先把该名字做成符号链接（curl 的 CREATE_ALWAYS 会顺着链接覆盖任意可写文件），
/// 或抢先落一个自己的 MSI。随机目录 + create_dir 排他创建能同时挡住这两种。
pub(crate) fn create_private_temp_dir(tag: &str) -> Result<PathBuf, String> {
    let base = std::env::temp_dir();
    for attempt in 0u32..5 {
        let dir = base.join(format!("dsh-{}-setup-{}", tag, random_temp_suffix(attempt)));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            // 撞名（几乎不可能）就换个随机值重试；目录已存在说明有人在那儿放了东西，不复用
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(i18n::fmt("setup_tempdir_fail", &[&e.to_string()])),
        }
    }
    Err(i18n::fmt("setup_tempdir_fail", &[&"random-name-collision".to_string()]))
}

/// 取官方清单里 `msi_name` 对应的 SHA-256（小写）。
/// 每一步失败都返回 Err —— 调用方据此中止安装，绝不退化成「不校验继续装」。
///
/// `pub(crate)`：toolchain 模块的受管安装共用这条「官方清单取哈希」链 ——
/// **信任锚只有一份**。形参名 `msi_name` 是历史沿革，语义就是「dist 目录里的
/// 文件名」，zip / tar.gz 同样适用（清单格式对三者一致）。
pub(crate) fn fetch_expected_sha256(dir: &Path, version: &str, msi_name: &str) -> Result<String, String> {
    if !detect::is_safe_node_version(version) {
        return Err(i18n::fmt("setup_verify_bad_version", &[&version]));
    }
    let page = detect::NODE_DOWNLOAD_PAGE.to_string();
    let url = detect::node_shasums_url_for(version);
    let dest = dir.join("SHASUMS256.txt");

    let mut curl_err = String::new();
    let mut ps_err = String::new();
    let mut downloaded = try_download_curl(&url, &dest, &mut curl_err, None, &page, &[]);
    // 与发布页那条路同一道防线（原来只有发布页有，这条是复核指出的不对称）：
    // curl 报成功但落盘的是**没解开的 gzip** 就当失败，交给 PowerShell 兜底重取一次。
    // 校验清单是「必须读到内容」的关键路径，不该因为一次编码故障就直接把用户堵死在中止上。
    if downloaded && file_starts_with_gzip(&dest) {
        downloaded = false;
    }
    if !downloaded {
        match try_download_powershell(&url, &dest, &page, &[]) {
            Ok(()) => downloaded = true,
            Err(e) => ps_err = e,
        }
    }
    if !downloaded {
        // 优先给 curl 的失败原因（最具体）；gzip 那条路上 curl 是「成功」的，
        // 此时 curl_err 为空，改用 PowerShell 的失败原因
        let detail = if !curl_err.trim().is_empty() {
            curl_err
        } else if !ps_err.trim().is_empty() {
            ps_err
        } else {
            i18n::t("setup_no_dl_tool").to_string()
        };
        return Err(i18n::fmt("setup_verify_dl_fail", &[&detail, &page]));
    }
    // 同发布页那条路：认得出裸 gzip、坏字节走 lossy（见 decode_download_bytes）
    let text = read_download_text(&dest)
        .map_err(|e| i18n::fmt("setup_verify_dl_fail", &[&e, &page]))?;
    // 去掉可能的 UTF-8 BOM：否则它会粘在第一行的哈希令牌前面，让 64 位长度校验误判
    let text = text.strip_prefix('\u{feff}').unwrap_or(text.as_str());

    // 清单每行形如：`<64 位十六进制>  node-v24.24.0-x64.msi`（文件名不含空格，
    // 所以按 (哈希, 名字) 成对取令牌即可；名字必须**整串相等**，不能只配前缀）
    for line in text.lines() {
        let mut it = line.split_whitespace();
        let hash = it.next().unwrap_or("");
        let name = it.next().unwrap_or("");
        if name != msi_name {
            continue;
        }
        if hash.len() != 64 || !hash.chars().all(|c| c.is_ascii_hexdigit()) {
            return Err(i18n::fmt("setup_verify_bad_digest", &[&msi_name, &page]));
        }
        return Ok(hash.to_ascii_lowercase());
    }
    Err(i18n::fmt("setup_verify_no_entry", &[&msi_name, &page]))
}

/// 读文件并算 SHA-256；先按 metadata 卡上限，避免异常大的文件把内存打满。
/// `pub(crate)`：toolchain 模块校验下载物时复用同一份实现（手写 SHA-256 只有一份）。
pub(crate) fn sha256_hex_of(path: &Path, max_bytes: u64) -> Result<String, String> {
    let len = std::fs::metadata(path)
        .map_err(|e| format!("{}: {}", path.display(), e))?
        .len();
    if len > max_bytes {
        return Err(i18n::fmt("setup_dl_too_large", &[&len, &max_bytes]));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("{}: {}", path.display(), e))?;
    Ok(sha256_hex(&bytes))
}

/// 从官方 dist 的 SHASUMS256.txt 解析该 LTS 线最新补丁版本号（如 "22.23.2"）。
/// 任何一步失败（无网络、镜像缺文件、格式意外）都返回 None，由调用方回退固定版本。
///
/// `pub(crate)`：toolchain 模块的受管 Node 安装用同一条「该 LTS 线最新补丁版」解析，
/// 版本来源只有一份（不再各自读 dist 清单）。
pub(crate) fn resolve_latest_lts_version(dir: &Path, last_err: &mut String) -> Option<String> {
    let url = detect::node_shasums_url();
    let dest = dir.join("SHASUMS256-latest.txt");

    let mut curl_err = String::new();
    let page = detect::NODE_DOWNLOAD_PAGE;
    let downloaded =
        try_download_curl(&url, &dest, &mut curl_err, None, page, &[])
            || try_download_powershell(&url, &dest, page, &[]).is_ok();
    if !downloaded {
        *last_err = if curl_err.trim().is_empty() {
            i18n::t("setup_no_dl_tool").to_string()
        } else {
            curl_err
        };
        return None;
    }
    // 同发布页那条路：解不出来就如实记账并回退固定版本（默认值会把「没解压」
    // 伪装成「清单是空的」，日志里看不出到底发生了什么）
    let text = match read_download_text(&dest) {
        Ok(s) => s,
        Err(e) => {
            let _ = std::fs::remove_file(&dest);
            *last_err = e;
            return None;
        }
    };
    let _ = std::fs::remove_file(&dest);

    // 清单每行形如：`<sha256>  node-v24.24.0-x64.msi`
    // 注意：必须是「node-v<完整版本>-x64.msi」，先剥掉前后缀再校验主版本线，
    // 否则会把 "node-v24." 当前缀吃掉主版本号，解析出 "24.0" 这种残缺值。
    let line_prefix = format!("{}.", detect::NODE_LTS_LINE);
    for token in text.split_whitespace() {
        let name = token.rsplit(['/', '\\']).next().unwrap_or(token);
        let Some(rest) = name.strip_prefix("node-v") else {
            continue;
        };
        let Some(v) = rest.strip_suffix("-x64.msi") else {
            continue;
        };
        if !v.starts_with(line_prefix.as_str()) {
            continue; // 其它 LTS 线的条目，跳过
        }
        if detect::is_safe_node_version(v) {
            return Some(v.to_string());
        }
    }
    *last_err = i18n::t("setup_node_no_msi_entry").to_string();
    None
}

/// 拼 `INSTALLDIR` 这个 msiexec 属性令牌（**必须原样送进命令行**）。
///
/// 为什么单独成函数、为什么不能走 `Command::arg`：msiexec 只认「引号包住值」的形态
/// （`INSTALLDIR="C:\Program Files\nodejs"`）。走 `Command::arg` 时，Rust 会因为值里
/// 含空格而把**整个** token 包成 `"INSTALLDIR=C:\Program Files\nodejs"`，msiexec 判定
/// 命令行非法 → 退出码 **1639**（ERROR_INVALID_COMMAND_LINE），并弹出一个跟 Node 毫无
/// 关系的 msiexec 对话框（用户会把它当成「奇怪的安装程序」，而 Node 一个字节都没装）。
///
/// 真机实测（包路径故意不存在 + `/qn`，解析阶段就能区分形态是否合法）：
///   裸空格 `INSTALLDIR=C:\Program Files\nodejs` → 被拒；
///   整段加引号 `"INSTALLDIR=C:\Program Files\nodejs"` → 被拒（这正是 Command::arg 的行为）；
///   `INSTALLDIR="C:\Program Files\nodejs"` 原样送 → **通过**；无空格路径三种写法都通过。
///
/// 所以这个返回值必须经 `CommandExt::raw_arg` 送入，**不要**改回 `cmd.arg(...)`。
/// 支持它被命令行设置的前提是 MSI 把它列进了 `SecureCustomProperties`
/// （本机缓存 MSI 实测：`...;INSTALLDIR;...` 在列）。
fn install_dir_token(dir: &str) -> String {
    format!("INSTALLDIR=\"{}\"", dir)
}

/// 引导安装 Node.js 的入口：下载物一律放进一次性随机私有目录，返回前整目录删除
/// （校验失败、安装失败、超时、用户取消等任何提前 return 的路径都不会留下安装包）。
fn install_node_blocking(app: &AppHandle, install_dir: Option<&str>) -> Result<String, String> {
    let dir = create_private_temp_dir("node")?;
    let result = install_node_verified(&dir, app, install_dir);
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn install_node_verified(
    dir: &Path,
    app: &AppHandle,
    install_dir: Option<&str>,
) -> Result<String, String> {
    // 先解析该 LTS 线的最新补丁版本；失败就用固定回退版本（绝不因为探测失败而卡住安装）
    let mut probe_err = String::new();
    let node_version = match resolve_latest_lts_version(dir, &mut probe_err) {
        Some(v) => {
            detect::record_node_version(&v);
            setup_progress(
                app,
                "download",
                &i18n::fmt("setup_lts_resolved", &[&detect::NODE_LTS_LINE, &v]),
            );
            v
        }
        None => {
            setup_progress(
                app,
                "download",
                &i18n::fmt(
                    "setup_lts_fallback",
                    &[&probe_err, &detect::NODE_LTS_VERSION.to_string()],
                ),
            );
            detect::NODE_LTS_VERSION.to_string()
        }
    };

    // 下载地址、清单条目名、落盘文件名都由**最终选定的版本号**推导，三者不会分叉；
    // 之前的写法是「拿全局状态的 node_msi_url 再反解文件名」，一旦两处版本不同步就会
    // 校验一个文件、安装另一个文件。
    let url = detect::node_msi_url_for(&node_version);
    let msi_name = detect::node_msi_file_name_for(&node_version);
    let dest = dir.join(&msi_name);
    let page = detect::NODE_DOWNLOAD_PAGE.to_string();
    // 让向导展示的下载地址与实际安装的版本保持一致
    detect::record_node_version(&node_version);

    // 先向官方要这个文件的 SHA-256（清单只有 2KB）：拿不到就立刻中止，
    // 既省下一次 30MB 的无用下载，也绝不让「无校验安装」成为退路。
    let expected = fetch_expected_sha256(dir, &node_version, &msi_name)?;

    setup_progress(
        app,
        "download",
        &i18n::fmt("setup_dl_start", &[&node_version, &url]),
    );

    // 方式一：curl.exe（Windows 10 1803+ 自带）；失败则回退 PowerShell Invoke-WebRequest
    // curl 下载时实时回报进度（MB / 百分比）；PS 回退路径拿不到流式落盘，只有提示行
    let mut last_err = i18n::t("setup_no_dl_tool").to_string();
    let via_curl = try_download_curl(&url, &dest, &mut last_err, Some(app), &page, &[]);
    if !via_curl {
        setup_progress(
            app,
            "download",
            &i18n::fmt("setup_curl_fallback", &[&last_err]),
        );
        try_download_powershell(&url, &dest, &page, &[])?;
    }

    // 体积只是一道粗筛（防下载被截断），真正的完整性判断在下面这次 SHA-256 比对。
    // 出错路径不需要单独清理文件：外层 install_node_blocking 会删掉整个私有目录。
    let meta = std::fs::metadata(&dest)
        .map_err(|_| i18n::fmt("setup_dl_missing", &[&dest.display().to_string(), &page]))?;
    if meta.len() < NODE_MSI_MIN_BYTES {
        return Err(i18n::fmt("setup_dl_incomplete", &[&meta.len(), &page]));
    }
    if meta.len() > NODE_MSI_MAX_BYTES {
        return Err(i18n::fmt(
            "setup_dl_too_large",
            &[&meta.len(), &NODE_MSI_MAX_BYTES],
        ));
    }

    // 核心校验：实际哈希与官方清单不一致就中止（不安装、不重试、不降级为无校验）
    let actual = sha256_hex_of(&dest, NODE_MSI_MAX_BYTES)?;
    if actual != expected {
        return Err(i18n::fmt(
            "setup_hash_mismatch",
            &[&msi_name, &expected, &actual],
        ));
    }
    setup_progress(
        app,
        "download",
        &i18n::fmt("setup_hash_ok", &[&node_version, &actual]),
    );

    setup_progress(app, "install", i18n::t("setup_install_launch"));

    // 自定义安装目录：官方 MSI 的目录选择页绑定在**公开属性 `INSTALLDIR`** 上
    // （本机缓存 MSI 的 Property 表实测 `WIXUI_INSTALLDIR = INSTALLDIR`，
    // Directory 表里 `INSTALLDIR -> nodejs`），而 `/passive` 根本不会画出那个页面，
    // 所以只能由我们把值直接传进去。留空则完全不传 = 官方默认目录（老行为不变）。
    // 注意：MSI 对拼错/不认识的属性是**静默忽略**的（照样返回 0），
    // 因此下面装完必须核对实际落点，否则就是在对用户说谎。
    if let Some(d) = install_dir {
        // 注意 `&d` 而不是 `d`：i18n::fmt 收的是 &[&dyn Display]，而 `&str` 指向的是
        // **不定长** 的 str，没法直接 coerce 成 &dyn Display —— 必须再取一层引用
        // （`&&str` 里的 &str 才是 Sized + Display）。这里 d 本身就是 &str，
        // 所以与别处「传 &String」的写法不同，别再抄顺手了。
        setup_progress(app, "install", &i18n::fmt("setup_dir_using", &[&d]));
    }

    // 运行官方 MSI：/passive 显示进度条但无需逐页点击；UAC 由 Windows 弹出（权限提升交给系统）
    // TODO(toolchain): 切到 toolchain::spawn（官方 MSI 整机安装；受管 zip 安装走
    // toolchain::managed，不解 MSI、不写注册表 —— 两条路语义不同，v1 各留各的）
    let mut cmd = Command::new("msiexec");
    cmd.arg("/i").arg(&dest).args(["/passive", "/norestart"]);
    if let Some(d) = install_dir {
        // 必须原样拼接（raw_arg），不能走 arg()：见 install_dir_token 的说明。
        // 走 arg() 会被重新加引号 → msiexec 1639 + 一个不属于 Node 的对话框。
        let token = install_dir_token(d);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.raw_arg(token);
        }
        // 本程序只在 Windows 跑；这一支只是让 crate 在别的平台也能编译。
        #[cfg(not(windows))]
        {
            cmd.arg(token);
        }
    }
    apply_no_window(&mut cmd); // 只是不创建控制台窗口；MSI 本身是 GUI 程序不受影响
    let mut child = cmd.spawn().map_err(|e| {
        i18n::fmt(
            "setup_msi_launch_fail",
            &[&e.to_string(), &detect::NODE_DOWNLOAD_PAGE.to_string()],
        )
    })?;

    let started = Instant::now();
    let code;
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                code = st.code().unwrap_or(-1);
                break;
            }
            Ok(None) => {
                if started.elapsed() >= Duration::from_secs(30 * 60) {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(i18n::t("setup_install_timeout").to_string());
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => return Err(i18n::fmt("setup_wait_exit_fail", &[&e.to_string()])),
        }
    }
    let _ = std::fs::remove_file(&dest); // 清理下载的安装包

    detect::invalidate_cache();
    setup_progress(app, "verify", i18n::t("setup_verifying"));
    match code {
        0 | 3010 => {
            // 关键修复：MSI 只改了注册表里的 PATH，本进程 PATH 仍是启动时的旧快照。
            // 不刷新它，随后 npm install -g 里 koffi 的生命周期脚本会报
            // 「'node' 不是内部或外部命令」而 npm error code 1。
            let added = detect::refresh_process_path();
            if added > 0 {
                setup_progress(app, "verify", &i18n::fmt("setup_path_refreshed", &[&added]));
            }
            // 自定义目录：先把该目录并进本进程 PATH，再做检测。这样 node 与**同目录的
            // npm** 都能被解析到，完全不依赖「安装器何时/是否把注册表 PATH 写成功」。
            // （实测踩过：文件确实装好在 D:\Programs\Node.js、注册表也有这条，
            //  但当时探测报「未检测到 node.exe」，向导退回上一步，用户只能手动重装。）
            if let Some(d) = install_dir {
                detect::prepend_process_path(Path::new(d));
            }
            let env = detect::full_detect();
            // 自定义目录的核对：MSI 返回 0 **不等于**「装到了用户要的目录」——
            // 属性名一旦写错、或官方改了 MSI 的作者方式，msiexec 会静默忽略它并
            // 装回默认目录。这里如实报错，把「你以为装到 D 盘、其实在 C 盘」这种
            // 最难发现的情况挡在成功提示之前。
            // 同时：只要 node.exe 真在那个目录里，就以**它**为准（而不是 PATH 里找到的
            // 那个），因为我们刚刚正是往那儿装的。
            if let Some(d) = install_dir {
                let exe = Path::new(d).join("node.exe");
                if !exe.is_file() {
                    // 先把两个分支统一成 `&str` 再取一次引用：两条分支的类型本来不同
                    // （&str 与 &'static str 能统一，&String 与 &&str 不能），
                    // 写成 &[&d, &(if .. { a } else { b })] 才不依赖上下文类型推导。
                    let detected = if env.node_found {
                        env.node_path.as_str()
                    } else {
                        i18n::t("setup_word_undetected")
                    };
                    return Err(i18n::fmt("setup_node_dir_mismatch", &[&d, &detected]));
                }
                let path = exe.to_string_lossy().to_string();
                // 版本读不到不影响「装好了」这个事实（与默认目录分支同一尺度）
                let ver = detect::quick_version(&exe, 10).unwrap_or_default();
                setup_progress(
                    app,
                    "verify",
                    &i18n::fmt("setup_node_detected", &[&path, &ver]),
                );
                return Ok(format!("{} {}", path, ver));
            }
            if env.node_found {
                let ver = env.node_version.clone().unwrap_or_default();
                setup_progress(
                    app,
                    "verify",
                    &i18n::fmt("setup_node_detected", &[&env.node_path, &ver]),
                );
                Ok(format!("{} {}", env.node_path, ver))
            } else {
                Err(i18n::fmt(
                    "setup_node_not_detected",
                    &[&code, &detect::NODE_DOWNLOAD_PAGE.to_string()],
                ))
            }
        }
        1602 => Err(i18n::t("setup_node_cancelled").to_string()),
        // 1639 = ERROR_INVALID_COMMAND_LINE：跟权限、磁盘都无关（原来那句通用的
        // 「权限不足/磁盘空间不足」会把人引到完全错误的方向 —— 实测踩过这个坑）。
        1639 => Err(i18n::t("setup_node_bad_cmdline").to_string()),
        c => Err(i18n::fmt("setup_node_fail_code", &[&c])),
    }
}

/// 把字节数格式化成 MB（保留 1 位小数）。
fn mb_str(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1048576.0)
}

/// 按 `Content-Length` + 已落盘字节数，向前端/日志发一次下载进度。
pub(crate) fn emit_download_progress(app: &AppHandle, done: u64, total: Option<u64>) {
    let msg = match total {
        Some(t) if t > 0 => {
            // 卡在 0..100：探大小那次 HEAD 不带 `--compressed`，而 GET 现在带 ——
            // 万一源站对某个文件也回压缩，已落盘（解压后）字节数就会超过 HEAD 看到的
            // 压缩长度，算出 >100% 的进度（甚至「53.6 / 11.5 MB」这种自相矛盾的显示）。
            let pct = (((done as f64) / (t as f64)) * 100.0).round().clamp(0.0, 100.0) as u64;
            i18n::fmt("setup_dl_progress", &[&pct, &mb_str(done), &mb_str(t)])
        }
        _ => i18n::fmt("setup_dl_progress_unknown", &[&mb_str(done)]),
    };
    setup_progress(app, "download", &msg);
}

/// 用 curl HEAD 探测下载总大小（失败只影响百分比显示，不阻断下载）。
/// `-sIL`：静默 + HEAD + 跟随重定向；取最后一个 content-length（重定向后的生效值）。
/// 同样限制协议（M-3）：这次请求只是探大小，但没理由是唯一一条允许降级的请求。
pub(crate) fn probe_content_length(curl: &Path, url: &str) -> Option<u64> {
    let args: Vec<String> = vec![
        "-sIL".into(),
        "--proto".into(),
        "=https".into(),
        "--proto-redir".into(),
        "=https".into(),
        "--max-time".into(),
        "20".into(),
        url.to_string(),
    ];
    let out = run_cmd_capture(&curl.to_string_lossy(), &args, "", Duration::from_secs(25)).ok()?.1;
    let mut len: Option<u64> = None;
    for line in out.lines() {
        let lower = line.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix("content-length:") {
            if let Ok(v) = rest.trim().parse::<u64>() {
                len = Some(v); // 多次重定向时保留最后一个
            }
        }
    }
    len
}

/// 下载来源守卫（安全审查 M-4 第 3 点）：只允许官方 dist 目录的 https 地址。
///
/// 现在所有 URL 都由 `detect.rs` 用常量前缀 + 经 `is_safe_node_version` 校验过的版本号拼出，
/// 构造上越不了界 —— 但那是**上游的性质**，不是这两个下载函数的性质。在这里显式拒绝，
/// 才能把「将来有人改了版本号来源（例如改成从 HTML 解析）」挡在下载动作之外，
/// 而不是指望每个调用方都记得自己已经校验过。
fn is_node_dist_url(url: &str) -> bool {
    url.starts_with("https://nodejs.org/dist/")
}

/// Python 那一侧的来源守卫：只放行我们**主动**取的三类地址 —— 下载页（解析最新稳定版）、
/// 发布页（取该安装包的 SHA-256）、`/ftp/python/<版本>/<安装包>` 本身。
/// 与 nodejs.org/dist 同一尺度：前缀固定，版本号由 `is_safe_python_version` 白名单拼出。
fn is_python_download_url(url: &str) -> bool {
    url.starts_with("https://www.python.org/downloads/")
        || url.starts_with("https://www.python.org/ftp/python/")
}

/// 两个下载函数共用的来源守卫：Node 与 Python 各自的白名单前缀。
fn is_allowed_download_url(url: &str) -> bool {
    is_allowed_download_url_for(url, &[])
}

/// 来源守卫的**参数化形态**。toolchain 模块共享同一条 curl / PowerShell 下载链时，
/// 用它追加**自己的** HTTPS 白名单常量 —— 守卫本身、curl 安全参数（`--proto` /
/// `--proto-redir` 强制 https）、PowerShell 编码命令只有这一份，各调用方的白名单
/// 是显式参数而不是散落的副本（避免"复制一份下载器"导致的纪律漂移）。
///
/// 前缀必须以 `https://` 开头，否则在这里直接忽略 —— 防降级的第一道闸在白名单本身。
fn is_allowed_download_url_for(url: &str, extra_prefixes: &[&str]) -> bool {
    if is_node_dist_url(url) || is_python_download_url(url) {
        return true;
    }
    extra_prefixes
        .iter()
        .any(|p| p.starts_with("https://") && url.starts_with(*p))
}

/// PowerShell 单引号字符串里，字面单引号要写成两个（`''`）。
///
/// 这**不是**注入防线（脚本已整体 base64 化，命令行上没有待解释的字符了），
/// 而是为了正确性：路径里的撇号（例如用户名 `O'Brien` 让 `%TEMP%` 带上单引号）
/// 会让脚本里的单引号字符串提前闭合，PowerShell 直接报语法错、下载失败。
pub(crate) fn ps_single_quote(s: &str) -> String {
    s.replace('\'', "''")
}

/// 把 PowerShell 脚本编成 `-EncodedCommand` 需要的 Base64(UTF-16LE)。
///
/// 两个细节都是 PowerShell 的硬要求：**UTF-16 小端**（不是 UTF-8、也不是本机 ANSI 代码页），
/// 以及标准 base64 的 `=` 填充。
pub(crate) fn encode_powershell_command(script: &str) -> String {
    let mut utf16 = Vec::with_capacity(script.len() * 2);
    for unit in script.encode_utf16() {
        utf16.extend_from_slice(&unit.to_le_bytes());
    }
    crate::secret::to_base64(&utf16)
}

/// curl 下载官方 Node.js 安装包：spawn 后轮询落盘文件大小，
/// 通过 setup-status 事件实时回报「已下载字节 / 百分比」（约 0.4s 一次）。
/// 返回 true 表示下载成功；失败原因写入 last_err。
///
/// `extra_allowed`：调用方（toolchain 模块）追加的 HTTPS 白名单前缀。
/// 本文件内部的调用一律传 `&[]`，行为与历史版本完全一致。curl 的安全参数
/// （`--proto =https`、`--proto-redir =https`、`--compressed`、`-fL`）**不再复制**，
/// 共享这一份 —— 这是"不复制安全参数"的落点。
pub(crate) fn try_download_curl(
    url: &str,
    dest: &Path,
    last_err: &mut String,
    app: Option<&AppHandle>,
    // 超时/失败文案里给用户看的「去哪儿手动下载」（Node → nodejs.org，Python → python.org）。
    // 两个下载来源共用本函数，所以这个页面只能由调用方给出，不能在这里写死。
    page: &str,
    extra_allowed: &[&str],
) -> bool {
    // 来源守卫放最前面：不认识的地址，连探大小都不做
    if !is_allowed_download_url_for(url, extra_allowed) {
        *last_err = i18n::fmt("setup_dl_bad_url", &[&url]);
        return false;
    }
    let Some(curl) = detect::where_lookup("curl.exe") else {
        *last_err = i18n::t("setup_no_curl").to_string();
        return false;
    };
    let total = probe_content_length(&curl, url);

    let args: Vec<String> = vec![
        "-fL".into(),
        // 只允许 https，**重定向后也只允许 https**（安全审查 M-3）。
        // curl 默认允许 HTTPS→HTTP 的降级重定向：一旦出现（代理劫持、上游改了跳转策略），
        // 后面整段下载就走明文；而我们的完整性校验用的 SHASUMS256.txt 也是同一条信道上
        // 取回来的，攻击者可以同时替换清单与 MSI 让比对自洽 —— 校验等于作废。
        // 两个开关都给上，不依赖某个 curl 版本里 --proto 是否自动继承到重定向：
        // 前者管首次请求，后者管重定向（`=https` 是「只留 https」的严格写法）。
        "--proto".into(),
        "=https".into(),
        "--proto-redir".into(),
        "=https".into(),
        "--retry".into(),
        "2".into(),
        "--connect-timeout".into(),
        "15".into(),
        "-sS".into(), // 静默（进度由我们自己按文件大小计算），但保留错误输出
        // 申请压缩并**由 curl 自动解压**。实测起因：python.org 的发布页（Fastly 缓存）
        // 在客户端压根没请求压缩时也回 `content-encoding: gzip`，于是落盘的是裸 gzip，
        // 后面读文本直接抛「stream did not contain valid UTF-8」—— 浏览器里能打开，
        // 是因为浏览器看到这个响应头就会解压。这个开关只在**响应头声明了压缩**时解码，
        // 对 MSI / exe / SHASUMS 这类没有 Content-Encoding 的下载没有任何副作用。
        "--compressed".into(),
        "-o".into(),
        dest.to_string_lossy().to_string(),
        url.to_string(),
    ];
    let mut cmd = Command::new(&curl);
    for a in &args {
        cmd.arg(a);
    }
    apply_no_window(&mut cmd);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            *last_err = e.to_string();
            return false;
        }
    };

    let started = Instant::now();
    let mut last_report = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                let mut err_pipe = child.stderr.take();
                let err_text = decode_console_output(&drain_pipe(&mut err_pipe));
                if st.success() {
                    // 收尾：无论是否发过，都补一次 100% 的进度
                    if let Some(app) = app {
                        let done = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
                        emit_download_progress(app, done, total);
                    }
                    return true;
                }
                *last_err = i18n::fmt("setup_curl_fail", &[&err_text.trim()]);
                return false;
            }
            Ok(None) => {
                if let Some(app) = app {
                    if last_report.elapsed() >= Duration::from_millis(400) {
                        last_report = Instant::now();
                        let done = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
                        emit_download_progress(app, done, total);
                    }
                }
                if started.elapsed() >= Duration::from_secs(15 * 60) {
                    let _ = child.kill();
                    let _ = child.wait();
                    *last_err =
                        i18n::fmt("setup_dl_timeout", &[&"900".to_string(), &page.to_string()]);
                    return false;
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(e) => {
                *last_err = e.to_string();
                return false;
            }
        }
    }
}

/// 回退下载：用 PowerShell 的 `Invoke-WebRequest` 取官方安装包。
///
/// 脚本通过 `-EncodedCommand` 以 Base64(UTF-16LE) 传入（安全审查 M-4）。
/// 原实现是 `format!` 拼一个含单引号的脚本再走 `-Command`，值里出现一个 `'`
/// 就能提前闭合字符串 —— 当下 URL 已被 `is_safe_node_version` 限成纯数字加点、
/// 路径是随机十六进制目录，所以不可注入，但安全性完全依赖上游白名单，属于「靠巧合」。
/// 改成编码命令后，命令行上只剩一个不透明的 base64 串，引号 / `$` / `;` 的语义全部消失：
/// 即便将来 URL 来源放宽（比如改成从 HTML 解析版本号），也不会变成命令注入。
///
/// `extra_allowed`：与 [`try_download_curl`] 同一参数 —— toolchain 模块共享这条
/// 回退链时追加自己的白名单。**编码命令、TLS12、来源守卫仍只有这一份**。
pub(crate) fn try_download_powershell(
    url: &str,
    dest: &Path,
    page: &str,
    extra_allowed: &[&str],
) -> Result<(), String> {
    // 与 curl 路径同一道来源守卫 —— 不能只有 curl 那条路受保护（M-4 第 3 点）
    if !is_allowed_download_url_for(url, extra_allowed) {
        return Err(i18n::fmt("setup_dl_bad_url", &[&url]));
    }
    // 契约（M-4 第 2 点）：能走到这里的地址必须是「常量前缀 + 白名单版本号」拼出来的。
    // 写成断言是为了让将来改 URL 来源的人在 `cargo test` 里就撞上，而不是在用户机上。
    debug_assert!(
        url.starts_with("https://nodejs.org/dist/v")
            || url.starts_with("https://nodejs.org/dist/latest-v")
            || url.starts_with("https://www.python.org/downloads/")
            || url.starts_with("https://www.python.org/ftp/python/")
            || extra_allowed.iter().any(|p| url.starts_with(*p)),
        "PowerShell 下载路径收到了非预期的 URL 形状：{url}"
    );

    let script = format!(
        "$ProgressPreference='SilentlyContinue'; [Net.ServicePointManager]::SecurityProtocol=[Net.SecurityProtocolType]::Tls12; Invoke-WebRequest -Uri '{}' -OutFile '{}'",
        ps_single_quote(url),
        ps_single_quote(&dest.display().to_string())
    );
    let args: Vec<String> = vec![
        "-NoProfile".into(),
        "-NonInteractive".into(),
        // 保留 `-ExecutionPolicy Bypass` 是有意的：执行策略管的是**脚本文件**（.ps1），
        // `-EncodedCommand` 是内联命令，本来就不受它约束；而脚本内容 100% 由本函数生成、
        // 没有任何外部输入能进入，所以这个开关不放大攻击面。反过来，去掉它却可能让回退
        // 下载路径在某些受管策略下失败（那等于用户彻底装不上 Node），风险不对称。
        // M-4 要修掉的是「引号拼接」，不是这个开关。
        "-ExecutionPolicy".into(),
        "Bypass".into(),
        "-EncodedCommand".into(),
        encode_powershell_command(&script),
    ];
    match run_cmd_capture("powershell", &args, "", Duration::from_secs(15 * 60)) {
        Ok((true, _)) => Ok(()),
        Ok((false, out)) => {
            let o = out.trim();
            let hint = if o.contains("Unable to connect")
                || o.contains("远程名称")
                || o.contains("resolve")
                || o.contains("denied")
            {
                i18n::t("setup_net_denied")
            } else {
                i18n::t("setup_ps_fail")
            };
            Err(i18n::fmt(
                "setup_ps_dl_fail",
                &[
                    &hint.to_string(),
                    &o.chars().take(300).collect::<String>(),
                    &page.to_string(),
                ],
            ))
        }
        Err(e) => Err(i18n::fmt("setup_dl_timeout", &[&e, &page.to_string()])),
    }
}

/// 拼 `npm install -g [--prefix <目录>] [--cache <目录>] [--registry <源>] <包名>` 的参数表
/// （纯函数，便于单测）。
///
/// 选项固定排在 `-g` 之后、包名之前：npm 允许选项出现在任意位置，固定位置只是为了让
/// **日志里那行命令**与用户从界面上复制的命令逐字一致（排查时少一层翻译）。
///
/// `None` 就是「不加这个选项」，而不是「加一个空值」：
///   - `prefix = None` → 不传 `--prefix`，npm 按自己的配置解析全局目录（默认行为）；
///   - `cache = None`  → 不传 `--cache`，npm 用自己的缓存配置（本程序没设置时就是它）；
///   - `registry = None` → 不传 `--registry`，npm 用 `.npmrc` 里那个源（**默认就是这条路**）。
///
/// ⚠ `registry` 只用于**用户点「换源重试」那一次**，绝不写进任何配置文件：
/// 源是供应链敏感配置，首选项里已有专门的「包源 registry」块管持久化，
/// 这里再写一份就会出现两个入口管同一件事，且用户会分不清哪个在生效。
fn dsh_install_args(
    pkg: &str,
    prefix: Option<&str>,
    cache: Option<&str>,
    registry: Option<&str>,
) -> Vec<String> {
    let mut args: Vec<String> = vec!["install".to_string(), "-g".to_string()];
    if let Some(d) = prefix {
        args.push("--prefix".to_string());
        args.push(d.to_string());
    }
    if let Some(c) = cache {
        args.push("--cache".to_string());
        args.push(c.to_string());
    }
    if let Some(r) = registry {
        args.push("--registry".to_string());
        args.push(r.to_string());
    }
    args.push(pkg.to_string());
    args
}

/// 把 npm 的失败输出翻成**用户能照着做**的一句建议（纯函数，便于单测）。
///
/// 输入是本次 npm 运行的输出尾部（几十行就够），返回已本地化的建议；
/// 认不出来时返回空串 —— 调用方据此退回原来那句「详见日志」，不编造原因。
///
/// 匹配的都是 npm 真实会打出来的错误码（`error code XXXX` / `verbose stack Error: …`）。
/// 顺序有讲究：`EIDLETIMEOUT` 必须排在 `ETIMEDOUT` 之前判断（前者更具体），
/// 否则会把「空闲超时」误报成「连接超时」。
fn npm_failure_hint(output_tail: &str) -> String {
    let s = output_tail.to_ascii_uppercase();
    let has = |needle: &str| s.contains(needle);

    // 空闲超时：下载过程中某个连接长时间没有数据流动。真机实测（2026-10-22）
    // 表现为「所有 tarball 都返回 200，但每个要 150+ 秒」，最后整次安装失败。
    if has("EIDLETIMEOUT") || has("IDLE TIMEOUT REACHED") {
        return i18n::t("upd_err_idle_timeout").to_string();
    }
    // 连接/响应超时（与上面不同：这是压根没连上或服务端不响应）
    if has("ETIMEDOUT") || has("ETIMEOUT") {
        return i18n::t("upd_err_timeout").to_string();
    }
    // 磁盘满
    if has("ENOSPC") {
        return i18n::t("upd_err_nospace").to_string();
    }
    // 文件被占用 / 删不掉：真机上常见于「DSH 没完全退出」或杀软扫描
    if has("EPERM") || has("EBUSY") {
        return i18n::t("upd_err_busy").to_string();
    }
    // 权限不足
    if has("EACCES") {
        return i18n::t("upd_err_denied").to_string();
    }
    // 网络类：DNS / 连不上 / 证书
    if has("ENOTFOUND") || has("ECONNREFUSED") || has("ECONNRESET") || has("CERT_") {
        return i18n::t("upd_err_network").to_string();
    }
    String::new()
}

/// 取「本机配置里可用的 npm 缓存目录」，供**所有由本程序派生的 npm** 使用。
///
/// 设置页存的值在这里**再过一次校验**：`config.json` 是明文文件，手改/损坏的值不能
/// 直接进命令行（与其它路径字段同一条原则：校验发生在每一次使用点，不只是保存时）。
/// 校验不过就当没设置（`None` = 不传 `--cache`，npm 用自己的配置），绝不把可疑字符串
/// 拼进命令行。
fn npm_cache_for_use(cfg: &Config) -> Option<String> {
    config::validate_npm_cache_dir(&cfg.npm_cache_dir).ok().flatten()
}

/// 从「当前 DSH 实际所在的位置」反推 npm 的全局目录（`dsh.cmd` 就躺在它的全局目录里），
/// 供**更新**与**全局包列表**使用 —— 保证更新装回原地，而不是在默认目录里再装一份。
///
/// 为什么不存一个配置字段：DSH 现在装在哪本来就是看得见的事实，存字段等于多一份需要
/// 同步的状态（用户手工改过 dsh_path、向导中途退出、装了第二份……都会让它与事实不符），
/// 而「以事实为准」的推导在任何一条路径上都成立。
///
/// 两个保守条件，任一不成立就返回 None（= 与今天完全一样，不传 `--prefix`）：
///   - 该目录下确实有 `node_modules`（像 npm 的全局目录）。用户手工把 dsh_path 指到
///     某个无关目录时，不该往那里撒 node_modules；
///   - 它不是 npm 的默认全局目录（那就是默认 prefix，不传等价，少一处能写错的地方）。
fn npm_prefix_from_dsh_path(cfg: &Config) -> Option<String> {
    let dsh = config::validate_program_file("dsh_path", &cfg.dsh_path).ok()?;
    let dir = Path::new(&dsh).parent()?;
    if !dir.join("node_modules").is_dir() {
        return None;
    }
    let dir_s = dir.to_string_lossy().to_string();
    if config::same_dir(&dir_s, &detect::default_npm_prefix()) {
        return None;
    }
    Some(dir_s)
}

/// 记下「`~/.npmrc` 的 `prefix=` 原来指向哪」，再把所选目录写进去。
///
/// 返回值 = 该给用户看的一句提示（`None` = 本来就一致，没什么可说的）。
///
/// 为什么写之前要先把「原来的值」记进 `config.json`（`npm_prefix_prev`）：卸载时要把这一行
/// **原路退回**，而恢复所需的信息在 npm 那边已经没了（它只知道当前值）。直接删掉那一行会
/// 把「用户本来自己配过 prefix」的机器悄悄改回 npm 默认目录 —— 那台机器上**其它**全局包
/// 会因此集体「找不到」。记不住原值时一律**不动那一行**（见 uninstall_dsh 的处理）。
///
/// 两处调用：向导引导安装（装前写）与「更新 DSH」（旧机器只能靠这条被治好）。
/// 写失败不是致命错误（`--prefix` 仍在，安装/更新照样落回原地），所以这里只把原因说出来。
///
/// 返回值 = `(给用户看的一句话, 是不是失败说明)`；`None` = 本来就一致，没什么可说的。
/// 用二元组而不是「字符串前缀判断」：那是拿文案当协议，改一个字就静默失效。
fn sync_npm_prefix(app: &AppHandle, dir: &str, pkg: &str) -> Option<(String, bool)> {
    match config::apply_npm_prefix(Some(dir)) {
        Ok(outcome) => {
            if !outcome.changed() {
                return None; // 本来就一致：不必重复说一遍
            }
            // 写成功才记原值：失败时 config.json 不该出现一个「其实没生效」的记忆。
            // 这里失败也不打断安装 —— 只影响将来卸载时能否原路退回（那就走保守路径）。
            let _ = config::set_npm_prefix_prev(app, outcome.previous());
            // `&dir` / `&pkg` 里的**第二层 `&` 是必须的**：参数表会被统一成
            // `&dyn std::fmt::Display`，而 `dir` / `pkg` 本身是 `&str` —— 裸写 `dir`
            // 等于让 `str` 转 trait object（unsized，编译不过，CI 已经在这上面挂过两次）。
            // 凡是进 `i18n::fmt` 的参数，一律保证是 `&&…` 形态。
            let msg = i18n::fmt("setup_prefix_npmrc_written", &[&dir, &pkg]);
            Some((msg, false))
        }
        Err(e) => {
            let msg = i18n::fmt("setup_prefix_npmrc_fail", &[&dir, &e, &pkg]);
            Some((msg, true))
        }
    }
}

/// 引导安装 DSH：执行 `cmd /C <npm> install -g [--prefix <目录>] @deepseek-ai/dsh`，
/// 输出实时转发到日志面板，结束后自动重新检测。
///
/// `dir` = 用户在向导里指定的**安装位置**（= npm 的全局目录，最终作为 `--prefix` 交给
/// npm）；留空 = 不传 `--prefix`，由 npm 自己解析（默认 `%APPDATA%\npm`）。
///
/// 参数名刻意用**单词** `dir` 而不是 install_dir：Tauri 的 command 参数会在
/// camelCase / snake_case 之间做风格转换，而 `Option<String>` 在键名对不上时会
/// **静默变成 None**（= 悄悄装回默认目录）。单词名在哪种风格下都一致。
#[tauri::command]
pub async fn setup_install_dsh(app: AppHandle, dir: Option<String>) -> Result<(), String> {
    // 先把用户填的位置过一遍校验再占用 busy：不合法就直接返回（与 setup_install_node 同款），
    // 既不白白占用「正在安装」状态，也不留下半成品目录。
    let prefix = match config::validate_npm_prefix(dir.as_deref().unwrap_or("")) {
        Ok(p) => p,
        Err(e) => return Err(e),
    };
    {
        let state = app.state::<AppState>();
        if state.updating.swap(true, Ordering::SeqCst) {
            return Err(i18n::t("err_task_busy").to_string());
        }
    }

    let cfg = config::load(&app);
    if cfg.npm_path.trim().is_empty() || !Path::new(&cfg.npm_path).is_file() {
        app.state::<AppState>().updating.store(false, Ordering::SeqCst);
        return Err(i18n::fmt("setup_npm_missing", &[&cfg.npm_path]));
    }
    // 执行 npm 之前过路径策略（绝对 / 非 UNC / 无 `..` / 扩展名白名单 / 不在临时目录）；
    // 之后命令本身与子进程 PATH 都只用这个校验后的值
    let npm = match config::validate_program_file("npm_path", &cfg.npm_path) {
        Ok(p) => p,
        Err(e) => {
            app.state::<AppState>().updating.store(false, Ordering::SeqCst);
            return Err(e);
        }
    };
    // 包名会作为参数交给 npm，同样必须是纯字面量
    if let Err(e) = validate_arg_field("package_name", &cfg.package_name) {
        app.state::<AppState>().updating.store(false, Ordering::SeqCst);
        return Err(e);
    }

    // 之后的安装线程用 clone 出来的句柄（日志 / 事件都走它）
    let app2 = app.clone();

    // ---------- 先把这个位置写进 npm 自己的配置（本次修复的核心） ----------
    //
    // `--prefix <目录>` 只是**本次命令**的全局目录，npm 从不把它写进任何配置。所以装完之后
    // 机器上有两个「全局目录」：DSH 实际躺在所选目录里，而 npm 自己解析出来的仍是默认的
    // %APPDATA%\npm —— 用户裸 `npm uninstall -g @deepseek-ai/dsh` 于是去默认目录里找，
    // 那里没有这个包，npm 平静地报一句「up to date」，所选目录里的 dsh / dsh.cmd / dsh.ps1
    // 与 node_modules\@deepseek-ai\dsh 全部留下（真机现场）。
    //
    // 修法是让 npm 自己解析出的全局目录**就是**所选目录：把 `prefix=<目录>` 用最小行编辑
    // 写进用户级 `~/.npmrc`（与首选项「npm 缓存位置」写 `cache=` 同一套机制）。顺序上放在
    // 执行 npm **之前** —— 万一写不进去，用户不该得到一个「装好了却卸不掉」的现场。
    //
    // 顺手把子进程的 npm_config_prefix 也钉成同一个值（见下）：环境变量的优先级高于
    // 用户级配置，于是即便本机有项目级 .npmrc 之类的覆盖，这次安装也一定落在所选目录里。
    //
    // 必须在**写配置之前**问一次「npm 原来的全局目录」：下面决定「要不要把所选目录加进
    // 用户 PATH」时要用它做比较，而写完配置之后 npm 的答案就是我们刚写进去的那个值
    // ——拿写完之后的答案去比，等于每次都判「就是默认目录」，反而不会把新目录加进 PATH
    // （终端里 `dsh` 就找不到了）。
    let npm_default_prefix = detect::default_npm_prefix();
    let mut env_prefix: Option<String> = None;
    let mut prefix_note = String::new();
    if let Some(d) = prefix.as_deref() {
        env_prefix = Some(d.to_string());
        if let Some((note, is_fail)) = sync_npm_prefix(&app2, d, &cfg.package_name) {
            // 写失败要立刻落盘留痕；成功那句与安装结果一起给（见下面成功分支）
            if is_fail {
                logger::append_line(&logger::desktop_log_path(&app2), &note);
            }
            prefix_note = note;
        }
    }

    let pkg = cfg.package_name.clone();
    // 同 update_dsh：workspace_cwd 可能因路径策略失败，这里必须复位 updating，
    // 否则「正在更新」状态会永久卡住（后续更新与引导安装全部被 busy 挡住）
    let cwd = match config::workspace_cwd(&cfg) {
        Ok(c) => c,
        Err(e) => {
            app.state::<AppState>().updating.store(false, Ordering::SeqCst);
            return Err(e);
        }
    };
    // 目标目录必须先存在：npm 遇到不存在的 `--prefix` 会直接以
    // `ENOENT … lstat '<目录>'` 失败（真机实测），一句与「装不上」看不出关系的话。
    // 目录是我们自己指定的，就自己建（npm 不像 MSI 那样会替我们创建 prefix 本身）。
    if let Some(d) = prefix.as_deref() {
        if let Err(e) = std::fs::create_dir_all(d) {
            app.state::<AppState>().updating.store(false, Ordering::SeqCst);
            return Err(i18n::fmt("err_prefix_mkdir", &[&d, &e.to_string()]));
        }
    }
    // 缓存位置：设置页里填了就显式带上 `--cache`（与写进 `~/.npmrc` 的那个值一致，
// 所以日志里的命令复制出来行为相同）
    let cache = npm_cache_for_use(&cfg);
    // 引导安装不传 --registry：这条路没有「换源重试」入口，用 .npmrc 里那个源即可
    let args = dsh_install_args(&pkg, prefix.as_deref(), cache.as_deref(), None);
    // 命令行回显用**真正的参数表**拼，而不是手写模板：加一个选项（--prefix / --cache）
    // 时日志自动跟着变，也就不会出现「日志说一套、实际执行另一套」。
    let args_display = args.join(" ");
    std::thread::spawn(move || {
        if let Some(d) = prefix.as_deref() {
            setup_progress(&app2, "install", &i18n::fmt("setup_dsh_prefix_using", &[&d]));
        }
        emit_log(
            &app2,
            "launcher",
            i18n::fmt("setup_dsh_executing", &[&npm, &args_display]),
        );

        // 下载进度：计数 npm http fetch 行，每秒向向导进度区回报一次。
        // 放在安装闭包外层：进度标志要在 npm 进程结束后仍可置位。
        let fetch_counter = Arc::new(AtomicUsize::new(0));
        let npm_done = Arc::new(AtomicBool::new(false));
        {
            let app_tick = app2.clone();
            let counter = fetch_counter.clone();
            let done_flag = npm_done.clone();
            let started = Instant::now();
            std::thread::spawn(move || {
                while !done_flag.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(1000));
                    if done_flag.load(Ordering::Relaxed) {
                        break;
                    }
                    let n = counter.load(Ordering::Relaxed);
                    let secs = started.elapsed().as_secs();
                    setup_progress(&app_tick, "install", &i18n::fmt("setup_npm_progress", &[&n, &secs]));
                }
            });
        }

        let outcome: Result<i32, String> = (|| {
            // TODO(toolchain): 切到 toolchain::spawn
            let mut cmd = command_for(&npm, &args)?;
            cmd.current_dir(&cwd);
            // 同上：koffi 等原生依赖的 prebuild 脚本用裸 `node`，PATH 必须包含 node 目录
            cmd.env("PATH", detect::child_path_for(&[npm.as_str()]));
            // loglevel=http：npm 会把每次 registry 请求打成一行日志，
            // 日志读取线程据此给界面进度（「已下载 N 个包文件」）计数
            cmd.env("npm_config_loglevel", "http");
            // 全局目录钉死在所选位置：环境变量的优先级高于用户级 `~/.npmrc` 与任何
            // 项目级 `./.npmrc`，所以即便本机有别的覆盖，这次安装也一定落在用户选的地方
            // ——「装到哪」不能靠猜，它决定了之后 `npm uninstall -g` 能不能找到这份。
            if let Some(d) = env_prefix.as_deref() {
                cmd.env("npm_config_prefix", d);
            }
            apply_no_window(&mut cmd);
            cmd.stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            let mut child = cmd
                .spawn()
                .map_err(|e| i18n::fmt("setup_npm_spawn_fail", &[&e.to_string()]))?;
            let pid = child.id();

            // 放入 Job Object：引导期间本程序退出则一并结束，避免残留
            #[cfg(windows)]
            {
                let st = app2.state::<AppState>();
                if let Some(j) = win::create_kill_on_close_job(pid) {
                    *st.update_job.lock().unwrap() = Some(j);
                }
            }

            // 下载进度：日志读取线程会对每行 http fetch 计数（计数器在外层）

            if let Some(so) = child.stdout.take() {
                spawn_log_reader(
                    app2.clone(),
                    so,
                    "update",
                    "dsh-log",
                    false,
                    None,
                    Some(fetch_counter.clone()),
                    None,
                );
            }
            if let Some(se) = child.stderr.take() {
                spawn_log_reader(
                    app2.clone(),
                    se,
                    "update",
                    "dsh-log",
                    false,
                    None,
                    Some(fetch_counter.clone()),
                    None,
                );
            }

            let deadline = Instant::now() + Duration::from_secs(15 * 60);
            loop {
                match child.try_wait() {
                    Ok(Some(st)) => return Ok(st.code().unwrap_or(-1)),
                    Ok(None) => {
                        if Instant::now() >= deadline {
                            let _ = child.kill();
                            let _ = child.wait();
                            return Err(i18n::t("setup_npm_timeout").to_string());
                        }
                        std::thread::sleep(Duration::from_millis(400));
                    }
                    Err(e) => return Err(i18n::fmt("setup_npm_wait_fail", &[&e.to_string()])),
                }
            }
        })();
        npm_done.store(true, Ordering::Relaxed);

        {
            let st = app2.state::<AppState>();
            st.close_update_job();
            st.updating.store(false, Ordering::SeqCst);
        }

        match outcome {
            Ok(0) => {
                // 指定了安装位置时，「成功」以**那个目录里确实有 dsh.cmd** 为准，
                // 而不是 npm 的退出码 0 —— 与 Node 那次的教训同源：安装器报告成功、
                // 却把东西放到别处（`--prefix` 拼错时 npm 既可能报错，也可能按自己的
                // 配置解析），退出码看不出来。
                let landed = match prefix.as_deref() {
                    Some(d) => detect::dsh_cmd_in_dir(Path::new(d)),
                    None => None,
                };
                // 登记自定义位置：full_detect 立刻能看见它（不必等 PATH 生效/重启）
                if let Some(d) = prefix.as_deref() {
                    detect::set_extra_bin_dirs(vec![PathBuf::from(d)]);
                }
                detect::invalidate_cache();

                // 我们刚把 `prefix=<所选目录>` 写进 npm 自己的配置，这里**问回来核对**：
                // 装的这一份，与裸 `npm uninstall -g <包名>` 将来会去找的那一份，是同一份吗？
                // 被 npm_config_prefix 环境变量或项目级 `.npmrc` 压过时答案会是别处 ——
                // 那种情况下用户仍然卸不掉，必须当场说清楚，而不是等他自己发现（这次就是这样）。
                if let Some(d) = prefix.as_deref() {
                    if let Some(eff) = detect::effective_npm_prefix() {
                        if !config::same_dir(&eff, d) {
                            // 追加而不是直接 push('\n')：prefix_note 可能还是空的
                            // （比如写 `~/.npmrc` 那一步本身失败了），那样会多出一个空行。
                            // 三个元素都必须是 `&&…` 形态：数组元素类型会被统一成
                            // `&dyn Display`，`d` 是 `&str`，少了那一层 `&` 就报
                            // 「the size for values of type `str` cannot be known
                            // at compilation time」（GitHub Actions 上就是这么挂的）。
                            let note =
                                i18n::fmt("setup_prefix_effective_mismatch", &[&eff, &d, &pkg]);
                            if !prefix_note.is_empty() {
                                prefix_note.push('\n');
                            }
                            prefix_note.push_str(&note);
                            logger::append_line(&logger::desktop_log_path(&app2), &note);
                        }
                    }
                }

                if prefix.is_some() && landed.is_none() {
                    let env = detect::full_detect();
                    let mut msg = i18n::fmt(
                        "setup_dsh_mismatch",
                        &[&prefix.clone().unwrap_or_default(), &env.dsh_path],
                    );
                    if !prefix_note.is_empty() {
                        msg.push('\n');
                        msg.push_str(&prefix_note);
                    }
                    logger::append_line(&logger::desktop_log_path(&app2), &msg);
                    let _ = app2.emit(
                        "setup-result",
                        SetupResult { target: "dsh".to_string(), success: false, message: msg },
                    );
                } else {
                    // 自定义位置 → 写进**用户** PATH（终端里也能直接用 dsh；
                    // 也保证重启本程序后仍检测得到）。默认位置本来就在 PATH 里，不动。
                    // 比较用的是**改配置之前**问到的 npm 默认目录（见上面 npm_default_prefix）。
                    let mut path_note = String::new();
                    if let Some(d) = prefix.as_deref() {
                        if !config::same_dir(d, &npm_default_prefix) {
                            match detect::append_to_user_path(Path::new(d)) {
                                Ok(true) => emit_log(
                                    &app2,
                                    "launcher",
                                    i18n::fmt("setup_path_added", &[&d]),
                                ),
                                Ok(false) => emit_log(
                                    &app2,
                                    "launcher",
                                    i18n::fmt("setup_path_already", &[&d]),
                                ),
                                // PATH 写不进去不是安装失败：程序自己用完整路径启动 DSH，
                                // 但要说清楚「为什么终端里可能仍然找不到 dsh」
                                Err(e) => {
                                    path_note = i18n::fmt("setup_path_add_fail", &[&d, &e]);
                                    logger::append_line(&logger::desktop_log_path(&app2), &path_note);
                                }
                            }
                        }
                    }

                    // 报告实际落点：优先用「指定目录里核对到的那份」，其次才是检测结果
                    let found = landed
                        .map(|p| p.to_string_lossy().to_string())
                        .or_else(|| {
                            let env = detect::full_detect();
                            if env.dsh_found {
                                Some(env.dsh_path)
                            } else {
                                None
                            }
                        });
                    match found {
                        Some(path) => {
                            let mut msg = i18n::fmt("setup_dsh_success_msg", &[&path]);
                            if !path_note.is_empty() {
                                msg.push('\n');
                                msg.push_str(&path_note);
                            }
                            // 「已把 npm 的全局目录设为…」/「没能写进去，裸 npm uninstall 找不到它」
                            // 这类说明要跟着成功提示一起给（只写日志的话用户看不到）。
                            if !prefix_note.is_empty() {
                                msg.push('\n');
                                msg.push_str(&prefix_note);
                            }
                            logger::append_line(
                                &logger::desktop_log_path(&app2),
                                i18n::t("setup_dsh_ok_log"),
                            );
                            let _ = app2.emit(
                                "setup-result",
                                SetupResult { target: "dsh".to_string(), success: true, message: msg },
                            );
                        }
                        None => {
                            let mut msg = i18n::t("setup_dsh_notfound").to_string();
                            if !path_note.is_empty() {
                                msg.push('\n');
                                msg.push_str(&path_note);
                            }
                            let _ = app2.emit(
                                "setup-result",
                                SetupResult {
                                    target: "dsh".to_string(),
                                    success: false,
                                    message: msg,
                                },
                            );
                        }
                    }
                }
            }
            Ok(c) => {
                let msg = i18n::fmt("setup_dsh_fail_code", &[&pkg, &c]);
                logger::append_line(&logger::desktop_log_path(&app2), &msg);
                let _ = app2.emit(
                    "setup-result",
                    SetupResult { target: "dsh".to_string(), success: false, message: msg },
                );
            }
            Err(e) => {
                logger::append_line(&logger::desktop_log_path(&app2), &e);
                let _ = app2.emit(
                    "setup-result",
                    SetupResult { target: "dsh".to_string(), success: false, message: e },
                );
            }
        }
    });
    Ok(())
}

// ---------- 卸载 DSH（首选项最底部那个入口） ----------
//
// 为什么要有这个入口：`npm uninstall -g <包名>`（在 prefix 写进 npm 自己配置之后）已经能
// 删掉包本身、启动脚本与 `node_modules\@deepseek-ai\dsh`，但有两件 npm 永远不会替你做：
//   ① 回收**变空的** `@deepseek-ai` scope 目录（npm 只删包目录，不清理变空的父目录）；
//   ② 把 `~/.npmrc` 里那行由我们写入的 `prefix=` **原路退回**（npm 根本不知道那行是谁写的）。
// 这两件事只有 DSH Desktop 能做，因为它们只有 DSH Desktop 知道。

/// 清理结果里的一项（`kind` 是给前端做图标的分类，`status` 是给前端本地化的一句话）。
///
/// `Debug` 是给**测试**用的：断言失败时要把整份清单打出来（「空掉的 node_modules 应当被
/// 回收：{items:?}」），没有它编译器会报 E0277 —— 而「编译不过」和「断言失败」相比，
/// 贵得多（CI 上为了看一眼清单失败长什么样要重跑一次十几分钟的流水线）。
/// 这个结构体字段全是 String，派生的 Debug 不含任何敏感内容（凭据从不进这里）。
#[derive(Clone, Debug, Serialize)]
pub struct UninstallItem {
    /// 项目分类：package | scope | shims | node_modules | npmrc | home
    pub kind: String,
    /// 路径（home 这类没有路径时为空串）
    pub path: String,
    /// removed = 已删除 / kept = 有意保留 / failed = 删除失败 / absent = 本来就没有
    pub status: String,
    /// 失败时的**具体原因**（系统给的错误文案），成功/保留时为空串。
    /// 为什么要有它：真机上出现过「收尾报失败、却查不出为什么」，而 GUI 程序没有控制台、
    /// `eprintln!` 等于没说 —— 原因必须一路带回日志。
    #[serde(default)]
    pub detail: String,
}

/// 卸载结果。刻意不返回「人话」而返回结构化数据：文案要跟着界面语言走，
/// 而语言是前端的事（后端只在错误路径与日志里用 i18n）。
/// `Debug` 的用途同上（测试断言失败时打印整份报告）。
#[derive(Clone, Debug, Serialize)]
pub struct UninstallReport {
    pub success: bool,
    pub package_name: String,
    /// DSH 所在的全局目录（卸载目标）
    pub dir: String,
    /// npm 的原始输出（前端只用它给出错提示与「查看日志」的依据）
    pub output: String,
    pub items: Vec<UninstallItem>,
    /// **需要管理员权限**才能删掉的那些路径（`C:\Program Files\...` 之类）。
    ///
    /// 为什么单独一个字段而不是塞进 items：前端要据此**换一个按钮**（「以管理员身份重试」
    /// 取代无用的「重试」），而不是多显示一行失败 —— 同一批路径逐条列出来只会让人
    /// 以为要挨个点。空数组 = 没有这类路径（`serde(default)` 让旧调用点不必改）。
    #[serde(default)]
    pub needs_elevation: Vec<String>,
}

/// npm 的全局目录里，**只有这个 scope 目录**是我们有权在空掉之后回收的
/// （DSH 的包名就住在这里）；别的 scope 目录一律不碰。
const DSH_SCOPE_DIR: &str = "@deepseek-ai";
/// DSH 的启动脚本（npm 通常自己会删；这里是漏下时的保险丝）
const DSH_SHIM_NAMES: [&str; 3] = ["dsh", "dsh.cmd", "dsh.ps1"];

/// 停掉正在运行的 DSH，好让 npm 删得掉 `node_modules` 里的文件。
///
/// 为什么必须停：Windows 上正在运行的 `node` 占着包目录里的文件，npm 会以 EBUSY/EPERM
/// 失败（错误信息还长得像权限问题）。停不下来就**如实失败**，不假装可以继续。
fn stop_dsh_for_uninstall(app: &AppHandle) -> Result<(), String> {
    let st = current_status(app);
    if st == "running" || st == "starting" {
        stop_internal(app)?;
    } else if st == "running-external" {
        // 外部实例不是本程序启动的：断开内嵌页面即可，进程本身不归我们停
        destroy_dsh_webview(app);
        set_status(app, "idle", None);
    }
    Ok(())
}

/// 目录是不是**空的**（不存在也算「空」）。
///
/// 空目录才删：`@deepseek-ai` 下可能还有别的包（DSH 家目录里的插件就走 npm/pnpm 装，
/// 用户的其它东西也可能在），`node_modules` 更可能装着别的全局包 —— 那种情况一律保留。
fn dir_is_empty_or_absent(dir: &Path) -> bool {
    match std::fs::read_dir(dir) {
        Ok(mut it) => it.next().is_none(),
        Err(_) => true,
    }
}

/// **只在目录真空时**才删除它（不递归、不强行删），并返回处置结论（供结果清单显示）。
///
/// 这是卸载收尾唯一的目录删除原语：判断与删除写在同一处，就不会出现
/// 「判断时是空的、删除时已经不是」这类两段式逻辑的漏洞。
/// 不存在 → None（清单里不必出现）；非空 → Some("kept")；删成功/失败 → removed/failed。
///
/// 为什么带重试：真机连续两次出现「收尾报告已删、目录却还在」。`remove_dir`（底层是
/// `RemoveDirectoryW`）在 Windows 上会因**瞬时占用**失败 —— 杀软扫描、索引器、资源管理器
/// 正打开着那个空目录，都会让句柄短暂压住它（这类占用通常只有几十毫秒）。三次、逐次加长的
/// 重试足以吃掉这种抖动，而**真正删不掉**的情况（权限、目录其实非空）会在三次后如实报 failed，
/// 并且把系统错误码带回给日志 —— 上一次现场最大的问题就是「失败了但什么都没说」。
fn remove_dir_if_empty(dir: &Path) -> Option<(&'static str, Option<String>)> {
    if !dir.is_dir() {
        return None;
    }
    if !dir_is_empty_or_absent(dir) {
        return Some(("kept", None));
    }
    let mut last_err: Option<String> = None;
    for attempt in 0..3u32 {
        match std::fs::remove_dir(dir) {
            // 删完再确认一次存在性：`Ok(())` 本身不足以证明它没了
            Ok(()) if !dir.exists() => return Some(("removed", None)),
            Ok(()) => last_err = None,
            Err(e) => last_err = Some(e.to_string()),
        }
        if attempt < 2 {
            std::thread::sleep(std::time::Duration::from_millis(120 * (attempt as u64 + 1)));
        }
    }
    // 失败时把**具体原因**交回调用方写进日志（GUI 程序没有控制台，eprintln 等于没说）
    Some(("failed", last_err))
}

/// 卸载 DSH 时，**收尾该去哪个目录**做清理。
///
/// 为什么不能直接用 [`npm_prefix_from_dsh_path`] 的结果：那个函数的定位是
/// 「更新时该用哪个 `--prefix` 装回原地」，它的两条保守条件（目录下要有 `node_modules`、
/// 且不能等于 npm 的默认全局目录）在卸载收尾这里是**错的**：
///
/// 真机现场（2026-10-07）：用户 `~/.npmrc` 里是 `prefix=D:\Programs\npm`，
/// `dsh.cmd` 也在那里，**而这恰恰就是 npm 解析出的默认全局目录**
/// （向导装 DSH 时把那行写进去的结果）。于是 `npm_prefix_from_dsh_path` 因为
/// 「等于默认目录」而返回 `None` → 收尾清理整段被跳过 → npm 删掉包之后
/// `node_modules\@deepseek-ai` 留成一个空目录，界面却报「已成功卸载」。
/// 「默认目录」在这里不是「没有方向」，而是**最常见的正常落点**。
///
/// 三级来源，逐级放宽（都能用才用，推导不出就返回 None）：
///   ① `dsh.cmd` 实际所在的目录（最权威 —— 以磁盘事实为准）；
///   ② 卸载目标目录 `target`（dsh_path 不可信、但本次卸载确实是从那儿做的）；
///   ③ `~/.npmrc` 里那行 `prefix=` 的字面值（不启动任何进程，npm 问不动时仍拿得到）；
///   ④ 实在问不动才去问 npm 当前解析出的全局目录。
/// 全都推不出来时返回 None，调用方**如实报「收尾没做」**，绝不假装已经清理过。
fn uninstall_cleanup_dir(cfg: &Config, target: Option<&str>) -> Option<PathBuf> {
    // ① 最权威：从 dsh.cmd 的实际位置推导（不要求它等于默认目录）
    if let Some(dir) = dsh_dir_from_path(cfg) {
        return Some(dir);
    }
    // ② npm 自己的答案
    if let Some(p) = target {
        if !p.trim().is_empty() {
            return Some(PathBuf::from(p));
        }
    }
    // ③ ~/.npmrc 里的 prefix 行（甚至不需要问 npm）
    let from_file = npmrc_prefix_value();
    if !from_file.trim().is_empty() {
        return Some(PathBuf::from(from_file));
    }
    // 最后才问 npm（要启动进程，最慢也最可能失败）—— 注意它排在读文件之后，
    // 因为 `.npmrc` 里那行字面值在「npm 起不来」时仍然拿得到。
    detect::effective_npm_prefix().map(PathBuf::from)
}

/// `dsh.cmd` 所在目录（不要求那目录下有 `node_modules`、也不要求它不是 npm 默认目录）。
///
/// 与 [`npm_prefix_from_dsh_path`] 的差别只有一处，就是去掉那两条保守条件 —— 它们服务的是
/// 「装回去」的决策（往一个显然不是全局目录的地方撒 `node_modules` 是有害的），
/// 而「DSH 到底装在哪」这件事本身没有这种含糊：文件在哪就是哪。
fn dsh_dir_from_path(cfg: &Config) -> Option<PathBuf> {
    let dsh = config::validate_program_file("dsh_path", &cfg.dsh_path).ok()?;
    Path::new(&dsh).parent().map(|p| p.to_path_buf())
}

/// 从 `~/.npmrc` 的**内容**里取出 `prefix=` 的值。
///
/// 为什么用「读文件」而不是 `npm config get prefix`：卸载收尾必须能在 npm 缺失、
/// 进程启动失败这些情况下继续跑（那时恰恰最需要收尾）。纯文件系统操作，且不启动任何进程 ——
/// 这也顺带避开了 detect.rs 里那条「为了问 npm 而启动 npm」的 spawn 递归纪律。
fn npmrc_prefix_value() -> String {
    let Some(p) = detect::npm_userconfig_path() else {
        return String::new();
    };
    let Ok(content) = std::fs::read_to_string(&p) else {
        return String::new();
    };
    config::npmrc_prefix_value(&content).unwrap_or_default()
}

/// 包名最后一段（`@deepseek-ai/dsh` → `dsh`）：拼全局目录里的落点用。
fn last_path_segment(s: &str) -> &str {
    s.rsplit(['/', '\\']).next().unwrap_or(s).trim()
}

/// 某个全局目录里是不是装着这个包（`<目录>\node_modules\<包名>` 存在）。
fn global_pkg_dir(prefix: &str, pkg: &str) -> PathBuf {
    Path::new(prefix).join("node_modules").join(pkg)
}

/// pnpm 的**文件名候选**。
///
/// 为什么不止 `pnpm.cmd`：真机现场（2026-10-07）那台机器上 `where pnpm` 打出来的是
/// `C:\Program Files\nodejs\pnpm`（一个**目录**）与 `…\pnpm\pnpm.CMD`（注意大写 `.CMD`）——
/// pnpm 官方独立安装版 / corepack 装出来的是 `pnpm` + `pnpm.CMD` + `pnpm.exe` 这一组，
/// 且落在 `PNPM_HOME` **之下**再一级。只认 `pnpm.cmd` 会把这一种整个漏掉。
const PNPM_SHIM_NAMES: [&str; 4] = ["pnpm.cmd", "pnpm.CMD", "pnpm.exe", "pnpm"];

/// 收尾补删时**认得**的 pnpm 脚本全集（比 [`PNPM_SHIM_NAMES`] 多一个 `.ps1`：
/// `npm install -g pnpm` 会写出 `pnpm` / `pnpm.cmd` / `pnpm.ps1` 三个，而 npm 偶尔只删其中一个）。
///
/// 两种布局共用这一份：文件名集合本来就与「装在哪一级」无关 —— 差别只在**去哪个目录**找。
const PNPM_SCRIPT_NAMES: [&str; 5] = ["pnpm.cmd", "pnpm.CMD", "pnpm.ps1", "pnpm", "pnpm.exe"];

/// 一个「pnpm 可能住在这里」的落点：目录 + 具体哪个文件确实存在。
///
/// `Clone`/`Debug` 是给 `Vec<PnpmLocation>` 的克隆与测试断言用的（测试里要把落点
/// 打出来对比 `file`/`layout` 两个字段）。
#[derive(Clone, Debug)]
struct PnpmLocation {
    /// 脚本所在目录（npm 全局目录 或 `PNPM_HOME`）。
    dir: PathBuf,
    /// 相对于 `dir` 的文件名（PNPM_HOME 布局是 `pnpm\pnpm.CMD` 这种带一级的写法）。
    file: String,
    /// 这一份 pnpm 是怎么装的 —— 决定用哪条命令卸载。
    layout: PnpmLayout,
}

/// pnpm 的安装形态。卸载命令**随形态而变**，这是本次修复的核心（见 `uninstall_pnpm_inner`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum PnpmLayout {
    /// `npm install -g pnpm`：脚本与包都在同一个 npm 全局目录里 → `npm uninstall -g`。
    NpmGlobal,
    /// corepack / pnpm 官方独立安装版：脚本在 `PNPM_HOME`（其下**再一级**同名子目录），
    /// 包在别处 → 不是 npm 装的，得连脚本带包一起删（方案 B）。
    Standalone,
}

/// 扫出某个目录下**所有**真实的 pnpm 落点（不假设只有一种装法）。
///
/// 为什么不用「拼一个路径再 is_file」：那正是漏掉本次现场的写法。pnpm 的脚本可能
/// 在目录根部，也可能在同名子目录里（PNPM_HOME 布局），文件名还可能是
/// `pnpm.cmd` / `pnpm.CMD` / `pnpm.exe` / `pnpm` 中的任意一个。这里把两种布局都试一遍，
/// 谁真实存在谁算数。
///
/// 去重按 **(目录, 形态)** 而不是只按目录 —— 同一个目录里两种布局可以并存
/// （npm 装过一份、后来又装了独立版），那是**两处要分别删的东西**，按目录去重会把
/// 其中一处悄悄吞掉（第一版就是这么写的，与「两种布局都要认出来」的测试直接冲突）。
fn pnpm_install_locations(dir: &Path) -> Vec<PnpmLocation> {
    let mut out: Vec<PnpmLocation> = Vec::new();
    let mut push = |loc: PnpmLocation| {
        if !out.iter().any(|x| {
            x.layout == loc.layout
                && config::same_dir(&x.dir.to_string_lossy(), &loc.dir.to_string_lossy())
        }) {
            out.push(loc);
        }
    };
    // 布局 A：npm 全局目录（脚本直接躺在目录根部）
    for name in PNPM_SHIM_NAMES {
        let p = dir.join(name);
        if p.is_file() {
            push(PnpmLocation {
                dir: dir.to_path_buf(),
                file: name.to_string(),
                layout: PnpmLayout::NpmGlobal,
            });
            break; // 同一目录只记一个落点，删一次就够
        }
    }
    // 布局 B：PNPM_HOME 布局 —— 目录里躺着的是同名**子目录**，脚本在它下面
    for name in PNPM_SHIM_NAMES {
        let p = dir.join("pnpm").join(name);
        if p.is_file() {
            push(PnpmLocation {
                dir: dir.to_path_buf(),
                file: format!("pnpm\\{}", name),
                layout: PnpmLayout::Standalone,
            });
            break;
        }
    }
    out
}

/// 「卸载到底生效没有」的判据：**不看 npm 的退出码，看磁盘**。
///
/// 为什么必须这样：`npm uninstall -g --prefix <目录> <包>` 在「那个目录里根本没装它」时
/// **照样返回退出码 0**（输出只有一句 `up to date`）。真机现场：pnpm 被卸载的提示是
/// 「DSH 和 pnpm 已成功卸载」，而日志里那次 npm 的输出正是 `up to date in 863ms` ——
/// 一个字节都没删，界面却在报成功。退出码在这里是**不可信**的。
///
/// 生效判据：包目录 `node_modules\<包名>` 已经不在了。
/// 启动脚本是否漏删**不算**没生效 —— npm 偶尔漏删脚本，交给收尾清理即可，两条判据分开。
fn uninstall_took_effect(prefix: &str, pkg: &str) -> bool {
    !global_pkg_dir(prefix, pkg).exists()
}

/// 跑一次 `npm uninstall -g [--prefix <目录>] [--cache <目录>] <包名>`。
///
/// 返回 `(是否成功, npm 输出)`。卸载与安装对称：装的参数表见 `dsh_install_args`，
/// 卸载的目标目录同样由 `--prefix` 与 `~/.npmrc` 共同决定（两者在正常路径上是一致的）。
fn run_npm_uninstall(
    npm: &str,
    pkg: &str,
    prefix: Option<&str>,
    cache: Option<&str>,
) -> Result<(bool, String), String> {
    let mut args: Vec<String> = vec!["uninstall".to_string(), "-g".to_string()];
    if let Some(d) = prefix {
        args.push("--prefix".to_string());
        args.push(d.to_string());
    }
    if let Some(c) = cache {
        args.push("--cache".to_string());
        args.push(c.to_string());
    }
    args.push(pkg.to_string());
    // 以家目录为 cwd：与 update/setup 一致的「不落在项目目录里」纪律
    // （npm 会读 cwd 下的 `./.npmrc`，把 cwd 定在用户家目录比定在某个项目里更可预期）。
    let home = std::env::var("USERPROFILE")
        .or_else(|_| std::env::var("HOME"))
        .unwrap_or_default();
    run_cmd_capture(npm, &args, &home, Duration::from_secs(5 * 60))
}

/// 卸载之后收尾：回收变空的 scope 目录、`node_modules`，以及漏下的启动脚本。
///
/// 拆成两层是刻意的（与 detect.rs 的「决策内核 vs 动作」同一套思路）：
///   - [`cleanup_after_uninstall_items`] 只做判断与删除，**不碰 AppHandle**，
///     所以单元测试能直接构造临时目录树来验证它（测试里造不出 AppHandle）；
///   - 这一层只负责把失败写进日志 —— 真机现场出现过「界面按成功处理、空目录却还在」，
///     而当时日志里没有任何线索，所以失败必须留痕。
fn cleanup_after_uninstall(app: &AppHandle, dir: &Path) -> Vec<UninstallItem> {
    let items = cleanup_after_uninstall_items(dir);
    log_uninstall_cleanup_failures(app, &items);
    items
}

/// 把收尾里 `failed` 的条目写进日志。单独抽出来是为了让 [`uninstall_dsh_inner`] 那条
/// 「推导不出目录」的兜底分支也能用同一份留痕纪律（真机现场：报成功、目录还在、日志无痕）。
fn log_uninstall_cleanup_failures(app: &AppHandle, items: &[UninstallItem]) {
    for it in items.iter().filter(|i| i.status == "failed") {
        // 带上系统给的具体原因（`detail`）：上次现场只有一句笼统的「删除失败」，
        // 等于没有线索。有错误码/文案才能判断是权限、占用还是别的原因。
        emit_log(
            app,
            "update",
            i18n::fmt("log_uninstall_dir_remove_fail", &[&it.path, &it.detail]),
        );
    }
}

/// 收尾的**决策内核**：逐条尽力而为，把「删了什么 / 留了什么」如实带回。
/// 任何一步失败都不改变 npm 的结论 —— 它是收尾，不是判据。
fn cleanup_after_uninstall_items(dir: &Path) -> Vec<UninstallItem> {
    // ① 只删 DSH 自己的启动脚本。pnpm 那次收尾**不能**带上它们（见 collect_leftover_files）：
    // 那里删的是 pnpm 的脚本，把两套混进同一次遍历会让「这是谁的收尾」说不清。
    let shims: Vec<PathBuf> = DSH_SHIM_NAMES.iter().map(|n| dir.join(n)).collect();
    collect_leftover_files(dir, &shims)
}

/// 收尾的**共用地基**：删掉给定的文件，再按「先 scope 后 node_modules」的顺序回收空目录。
///
/// 为什么把 DSH / pnpm 两条收尾合并到这里：
///
/// 真机现场（2026-10-07）暴露的缺口是**顺序**问题 —— 引导安装把 pnpm 装进了 npm 全局目录
/// （`D:\Programs\npm`），于是：
///   1. 卸载 DSH 时收尾跑了一遍：`@deepseek-ai` 空了 → 删掉 ✓；而 `node_modules` 里
///      **还有 pnpm** → 记一条「已保留」，跳过；
///   2. 之后卸载 pnpm：包与脚本删掉了，但**没有任何收尾**，
///      于是 `node_modules\pnpm` 空壳留着、`node_modules` 只剩它因而也删不掉。
/// 结果 `@deepseek-ai` 干净了，`node_modules` 整个空在那儿 —— 比修之前更让人困惑，
/// 因为清单里那句「已保留」保留它的偏偏是我们自己刚删掉的 pnpm。
///
/// 现在 pnpm 那一步走完会**再收尾一次**，而这套「只删真空目录、不递归」的机制本来就在
/// DSH 那条路上被两条单测钉着（见 cleanup_after_uninstall_reclaims_only_what_dsh_left_behind）。
/// 幂等：目录非空就跳过，跑两次不会有副作用。
fn collect_leftover_files(dir: &Path, shims: &[PathBuf]) -> Vec<UninstallItem> {
    let mut items: Vec<UninstallItem> = Vec::new();
    let npm_node_modules = dir.join("node_modules");
    let scope = npm_node_modules.join(DSH_SCOPE_DIR);

    // ① 漏下的启动脚本（正常路径上 npm 已经删过了，这里只兜底）
    for p in shims {
        if !p.is_file() {
            continue;
        }
        let (status, detail) = match std::fs::remove_file(p) {
            Ok(()) => ("removed", String::new()),
            Err(e) => ("failed", e.to_string()),
        };
        items.push(UninstallItem {
            kind: "shims".to_string(),
            path: p.to_string_lossy().to_string(),
            status: status.to_string(),
            detail,
        });
    }

    // ② 空掉的 scope 目录（npm 不会回收它 —— 这就是那个「残留空目录」）
    if let Some((status, detail)) = remove_dir_if_empty(&scope) {
        items.push(UninstallItem {
            kind: "scope".to_string(),
            path: scope.to_string_lossy().to_string(),
            status: status.to_string(),
            detail: detail.unwrap_or_default(),
        });
    }

    // ③ `node_modules` 自己（只有在它**彻底空掉**时才删；有别人的包就保留）
    if let Some((status, detail)) = remove_dir_if_empty(&npm_node_modules) {
        items.push(UninstallItem {
            kind: "node_modules".to_string(),
            path: npm_node_modules.to_string_lossy().to_string(),
            status: status.to_string(),
            detail: detail.unwrap_or_default(),
        });
    }
    items
}

/// 卸载 DSH（首选项最底部「卸载 DSH」→ 确认框 → 这里）。
///
/// 顺序刻意是「先停服务 → 再让 npm 删 → 最后收尾」，理由见 stop_dsh_for_uninstall 与
/// cleanup_after_uninstall 的注释。任何一步失败都**如实返回**，绝不把「没删干净」说成成功。
#[tauri::command]
pub async fn uninstall_dsh(app: AppHandle) -> Result<UninstallReport, String> {
    // 与更新/引导安装同一套门禁：安全模式期间状态机归安全实例所有；
    // 有别的任务在跑（更新、引导安装）时也不该同时卸载。
    if crate::safe::is_active(&app) {
        return Err(i18n::t("err_safe_active_op").to_string());
    }
    let state = app.state::<AppState>();
    if state.updating.swap(true, Ordering::SeqCst) {
        return Err(i18n::t("err_task_busy").to_string());
    }
    // 从这一刻起，后面任何一条早退路径都必须把 updating 复位（否则「正在更新」永久卡住）
    let result = uninstall_dsh_inner(&app);
    state.updating.store(false, Ordering::SeqCst);
    result
}

fn uninstall_dsh_inner(app: &AppHandle) -> Result<UninstallReport, String> {
    let cfg = config::load(app);
    if let Err(e) = validate_arg_field("package_name", &cfg.package_name) {
        return Err(e);
    }
    // 卸载目标 = DSH 实际所在的全局目录（更新那条路用的是同一个推导）
    let target = npm_prefix_from_dsh_path(&cfg);
    if target.is_none() {
        // 两个不同的现实要分开报：dsh_path 本身无效 vs 它就在 npm 默认全局目录里
        // （后者不需要 --prefix，走默认目录正好）。
        if config::validate_program_file("dsh_path", &cfg.dsh_path).is_err() {
            return Err(i18n::t("err_uninstall_nodsh").to_string());
        }
    }
    let npm = match config::validate_program_file("npm_path", &cfg.npm_path) {
        Ok(p) => p,
        Err(_) if Path::new(&cfg.npm_path).is_file() => {
            return Err(i18n::fmt("err_uninstall_npm", &[&cfg.npm_path]))
        }
        Err(e) => return Err(e),
    };
    let cache = npm_cache_for_use(&cfg);

    stop_dsh_for_uninstall(app)?;
    set_status(app, "updating", None);

    let (ok, out) = run_npm_uninstall(&npm, &cfg.package_name, target.as_deref(), cache.as_deref())?;
    // npm 的完整输出落盘（与更新/安装同一条纪律：日志里才有排查依据）
    if !out.trim().is_empty() {
        logger::append_line(&logger::desktop_log_path(app), &out);
    }
    // 退出码 0 **不等于**删掉了：`npm uninstall -g --prefix <目录> <包>` 在「那个目录里
    // 没装这个包」时也返回 0（输出只有一句 `up to date`）。所以这里按磁盘核对落点。
    let removed = match target.as_deref() {
        Some(p) => uninstall_took_effect(p, &cfg.package_name),
        None => true, // 走 npm 默认目录（没有 --prefix）：目标目录不是我们能推导的，以退出码为准
    };
    if !ok || !removed {
        let msg = if ok {
            // 退出码 0 但东西还在：把这条真实原因说清楚，而不是含糊地说「失败」。
            // 先绑定成变量再取引用 —— 直接 `&target.as_deref().unwrap_or("")` 在参数表里
            // 拿不到 `&&str`（这正是 CI 挂过三次的那个坑）。
            let dir = target.as_deref().unwrap_or("");
            i18n::fmt("log_uninstall_no_effect", &[&dir, &out])
        } else {
            i18n::fmt("log_uninstall_fail", &[&out])
        };
        emit_log(app, "update", msg);
        set_status(app, "idle", None);
        return Ok(UninstallReport {
            success: false,
            package_name: cfg.package_name.clone(),
            dir: target.clone().unwrap_or_default(),
            output: out,
            items: Vec::new(),
            // DSH 自己那一步从不留下「需要管理员权限」的路径：npm 全局目录通常是用户可写的，
            // 写不进的情况会作为 npm 的失败原样报出（而不是在这里要求提权）。
            needs_elevation: Vec::new(),
        });
    }

    let mut items: Vec<UninstallItem> = Vec::new();
    // 收尾目录**不能**跟着 `target` 走：`target` 为 None（DSH 装在 npm 自己的默认全局目录里
    // —— 向导装完的常态）时，正是最需要回收空 scope 目录的时候，见
    // `uninstall_cleanup_dir` 的注释。
    match uninstall_cleanup_dir(&cfg, target.as_deref()) {
        Some(dir) => items.extend(cleanup_after_uninstall(app, &dir)),
        None => {
            // 三级来源都推不出来：如实说明「这一步没做」，而不是让用户对着残留的空目录
            // 以为程序已经清理过了（真机现场就是这么反馈的）。
            emit_log(app, "update", i18n::t("log_uninstall_cleanup_skipped").to_string());
            items.push(UninstallItem {
                kind: "scope".to_string(),
                path: String::new(),
                status: "skipped".to_string(),
                detail: String::new(),
            });
        }
    }

    // `~/.npmrc` 里那行 `prefix=`：只有「确实是我们写的」才允许动（claimed 标志）。
    //
    // 为什么这条策略不能放开成「只要它指向 DSH 的目录就删」：**我们分不清**
    // 「这行是用户自己写的」与「是我们写的但记录丢了」。删掉一行用户自己写的 prefix，
    // 会让那台机器上**其它**全局包集体「找不到」—— 卸载 DSH 绝不该有这种副作用。
    // 所以宁可留下一行（并在结果里给出删除命令），也不猜。
    let (npmrc_status, npmrc_path) = if cfg.npm_prefix_claimed {
        let wanted = if cfg.npm_prefix_prev.trim().is_empty() {
            None // 写之前本来就没有这一行 → 删掉它，还用户一个干净的配置
        } else {
            // 写之前用户自己配过 → 原路退回（而不是删掉，那会让别的全局包「找不到」）
            Some(cfg.npm_prefix_prev.trim().to_string())
        };
        let restoring = wanted.is_some();
        match config::apply_npm_prefix(wanted.as_deref()) {
            // 「本来就一致」= 一个字节都没动 → 如实报「未改动」，而不是「已删除 / 已恢复」
            Ok(o) if !o.changed() => ("unchanged".to_string(), detect::npm_userconfig_path()),
            Ok(_) => (
                if restoring { "restored" } else { "removed" }.to_string(),
                detect::npm_userconfig_path(),
            ),
            Err(e) => {
                logger::append_line(&logger::desktop_log_path(app), &e);
                ("failed".to_string(), detect::npm_userconfig_path())
            }
        }
    } else {
        // 保守路径：没有「这行是我们写的」的证据 → 一个字节都不动。
        // 旧版本装好的机器、以及用户自己 `npm config set prefix` 写的那一行，走的都是这条。
        ("kept_manual".to_string(), detect::npm_userconfig_path())
    };
    items.push(UninstallItem {
        kind: "npmrc".to_string(),
        path: npmrc_path.map(|p| p.to_string_lossy().to_string()).unwrap_or_default(),
        status: npmrc_status,
        detail: String::new(),
    });

    // DSH 家目录：**有意保留**（会话、配置、凭据都在里面），但要在结果里明说，
    // 否则用户会以为「卸载是不是没删干净」。
    items.push(UninstallItem {
        kind: "home".to_string(),
        path: cfg.dsh_home_dir.clone(),
        status: "kept".to_string(),
        detail: String::new(),
    });

    // 清掉指向已删程序的路径并把状态归位（检测结果会自然变成「未找到 DSH」）
    let _ = config::write_config_key(app, "dsh_path", "");
    detect::invalidate_cache();
    set_status(app, "idle", None);
    emit_log(app, "update", i18n::t("log_uninstall_ok").to_string());

    Ok(UninstallReport {
        success: true,
        package_name: cfg.package_name.clone(),
        dir: target.unwrap_or_default(),
        output: out,
        items,
        needs_elevation: Vec::new(),
    })
}

/// 卸载 pnpm（卸载 DSH 之后的追加提问：用户答「是」才走这里）。
///
/// `dir` = 前端把「刚刚卸载 DSH 用的那个目录」原样带回来。这个参数是**必须的**：
/// 上面的流程在卸载 DSH 成功后就把 `dsh_path` 清空了，后端再想推导那个目录已经无从推导
/// —— 第一版就是这样漏掉的，结果命令退化成 `npm uninstall -g pnpm`（没有 `--prefix`），
/// 在默认全局目录里什么都没删，却因为退出码 0 被报成了「已成功卸载」（真机现场）。
///
/// 参数名用单词 `dir`，与 setup_install_dsh 同一个理由：Tauri 会在 camelCase / snake_case
/// 之间做风格转换，`Option<String>` 在键名对不上时会**静默变成 None**。
#[tauri::command]
pub async fn uninstall_pnpm(app: AppHandle, dir: Option<String>) -> Result<UninstallReport, String> {
    if crate::safe::is_active(&app) {
        return Err(i18n::t("err_safe_active_op").to_string());
    }
    let state = app.state::<AppState>();
    if state.updating.swap(true, Ordering::SeqCst) {
        return Err(i18n::t("err_task_busy").to_string());
    }
    let result = uninstall_pnpm_inner(&app, dir);
    state.updating.store(false, Ordering::SeqCst);
    result
}

/// 可能要卸载 pnpm 的**候选全局目录**（去重、保持优先级）：
///   ① 前端带回来的目录（刚卸载 DSH 的那个 —— 正常路径上就是它）
///   ② `dsh_path` 还能推导出来的目录（防御性：万一前端没带）
///   ③ npm 自己解析出的全局目录
///   ④ **node 自身所在目录** —— 这一条是 2026-10-06 真机补上的：向导的「引导安装 pnpm」
///      跑的是 `npm install -g pnpm`（**不带 `--prefix`**，见 install_pnpm_blocking），
///      于是 pnpm 落在「npm 当时的默认全局目录」里；如果那台机器后来才配 `prefix=`，
///      pnpm 就留在 node 目录下（真机现场：`C:\Program Files\nodejs\pnpm.CMD`）。
///      少了这条候选，界面就会把「pnpm 明明装着、只是不在 DSH 的目录里」报成
///      「请照你当初安装它的方式卸载」——对用户毫无帮助。
///   ⑤ npm 在 Windows 上的默认全局目录
///
/// 为什么要一串候选：pnpm 未必住在 DSH 的全局目录里。只试一个目录，就会出现
/// 「npm 说没装这个包、退出码 0、界面报成功」这种假成功 —— 而挨个候选去**看文件系统**
/// 是廉价的（不跑 npm），只有真躺着 pnpm 脚本的那个才会拿去卸载。
///
/// 顺序即优先级：用户明确带回来的目录（刚卸 DSH 用的那个）排最前，其余按「谁更可能是它家」排。
/// 返回的是**落点**而不是目录串（[`PnpmLocation`]）：目录本身不足以判断该怎么卸载 ——
/// 同一个目录里既可能是 `npm install -g pnpm` 装的，也可能是 PNPM_HOME 布局的
/// 同名子目录，两者要跑的命令不一样（见 [`pnpm_candidate_locations`]）。
fn pnpm_candidate_dirs(cfg: &Config, hint: Option<&str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |v: String| {
        let t = v.trim().trim_end_matches(['\\', '/']).to_string();
        if t.is_empty() {
            return;
        }
        if !out.iter().any(|d| config::same_dir(d, &t)) {
            out.push(t);
        }
    };
    if let Some(h) = hint {
        push(h.to_string());
    }
    if let Some(p) = npm_prefix_from_dsh_path(cfg) {
        push(p);
    }
    if let Some(p) = detect::effective_npm_prefix() {
        push(p);
    }
    if let Some(node) = detect::find_node_exe() {
        if let Some(d) = node.parent() {
            push(d.to_string_lossy().to_string());
        }
    }
    if let Some(base) = std::env::var("APPDATA").ok() {
        push(Path::new(&base).join("npm").to_string_lossy().to_string());
    }
    out
}

/// 把候选目录展开成**真实存在的 pnpm 落点**（每个目录可能有两种布局，见 [`PnpmLocation`]）。
///
/// 「筛出零个候选」这件事必须与「筛出了但都删不掉」分开报 —— 前者是「压根没找到 pnpm
/// 该在哪」，后者是「找到了但删不动」。2026-10-07 的现场正好是**被静默并入前者**的那种：
/// pnpm 以 PNPM_HOME 布局存在，而筛选条件只认 `<目录>\pnpm.cmd`，于是落点为零，
/// 界面却在报「已成功卸载」。
fn pnpm_candidate_locations(cfg: &Config, hint: Option<&str>) -> Vec<PnpmLocation> {
    let mut out: Vec<PnpmLocation> = Vec::new();
    for d in pnpm_candidate_dirs(cfg, hint) {
        for loc in pnpm_install_locations(Path::new(&d)) {
            // 与 pnpm_install_locations 同一把尺子：按 (目录, 形态) 去重，
            // 否则同一目录里的第二种布局会被悄悄吞掉。
            if !out.iter().any(|x| {
                x.layout == loc.layout
                    && config::same_dir(&x.dir.to_string_lossy(), &loc.dir.to_string_lossy())
            }) {
                out.push(loc);
            }
        }
    }
    out
}

fn uninstall_pnpm_inner(app: &AppHandle, dir: Option<String>) -> Result<UninstallReport, String> {
    let cfg = config::load(app);
    let npm = match config::validate_program_file("npm_path", &cfg.npm_path) {
        Ok(p) => p,
        Err(_) if Path::new(&cfg.npm_path).is_file() => {
            return Err(i18n::fmt("err_uninstall_npm", &[&cfg.npm_path]))
        }
        Err(e) => return Err(e),
    };
    let cache = npm_cache_for_use(&cfg);
    // 只把「文件系统里真的躺着 pnpm」的候选拿去卸载：既避免对着一堆无关目录空跑 npm，
    // 也让「pnpm 到底在哪、以什么形态装的」这件事以事实为准（而不是猜一个固定文件名）。
    let candidates: Vec<PnpmLocation> = pnpm_candidate_locations(&cfg, dir.as_deref());

    set_status(app, "updating", None);
    let mut last_out = String::new();
    let mut used: Option<PnpmLocation> = None;
    let mut items: Vec<UninstallItem> = Vec::new();
    // 权限不足而删不掉的路径（存字符串：它们最终要进 UninstallReport 的
    // needs_elevation，那是 Vec<String>，中途转成 PathBuf 只会平白多一次转换）。
    // 只收**系统位置**里的那些（needs_elevation）：别处失败（占用、非空等）弹 UAC
    // 也没用，那样只会白白吓用户一跳。
    let mut denied: Vec<String> = Vec::new();
    for loc in &candidates {
        // 落点还在吗？（下一轮候选的判断要用）—— 不在就当它已处理过。
        if !loc.dir.join(&loc.file).is_file() {
            continue;
        }
        let (out, removed_items, denied_here) =
            remove_pnpm_at(app, &npm, loc, cache.as_deref());
        if !out.trim().is_empty() {
            logger::append_line(&logger::desktop_log_path(app), &out);
        }
        last_out = out;
        items.extend(removed_items);
        denied.extend(denied_here.into_iter().filter(|p| needs_elevation(Path::new(p))));
        if !pnpm_still_present(loc) {
            used = Some(loc.clone());
            break;
        }
    }
    set_status(app, "idle", None);

    let Some(loc_used) = used else {
        // 没删掉。三种现实必须分开说，混成一句「失败」用户没法行动：
        //   ① 所有候选目录里都没有 pnpm → 它根本不是 npm 全局装的，或装在别的地方
        //   ② 找到了、也试着删了，但**还在**（多半要管理员权限）→ 给出它在哪 + npm 的话
        //   ③ 找到了、删掉了，但检测仍能看见它 → 同 ②，交给用户手动处理
        let detected = detect::find_pnpm_cmd().map(|p| p.to_string_lossy().to_string());
        // 按**引用**匹配（`Some(ref p)`）：`detected` 后面还要用来填 UninstallItem 的 path，
        // 按值匹配会把它移走（CI 上就是这里报的 E0382）。
        let (status, msg) = match detected {
            Some(ref p) => (
                "still_elsewhere",
                // as_str()：让数组元素保持 `&&str` 的统一形态（同 CI 挂过三次的那个坑）
                i18n::fmt("log_uninstall_pnpm_giveup", &[&p.as_str(), &last_out]),
            ),
            None if candidates.is_empty() => (
                "failed",
                i18n::fmt("log_uninstall_pnpm_not_found", &[&last_out]),
            ),
            None => ("failed", i18n::fmt("log_uninstall_pnpm_fail", &[&last_out])),
        };
        emit_log(app, "update", msg);
        // 逐个落点如实回报（哪些删了、哪些没删成、为什么）
        let mut all = items;
        all.push(UninstallItem {
            kind: "package".to_string(),
            path: detected.unwrap_or_default(),
            status: status.to_string(),
            detail: String::new(),
        });
        return Ok(UninstallReport {
            success: false,
            package_name: "pnpm".to_string(),
            dir: dir.unwrap_or_default(),
            output: last_out,
            // 用 items 把「它其实在哪」带回给界面（前端按 kind/status 渲染成一行人话）
            items: all,
            // 权限不足时**非空** —— 前端据此把「重试」换成「以管理员身份重试」并走 UAC。
            needs_elevation: denied,
        });
    };

    emit_log(app, "update", i18n::t("log_uninstall_pnpm_ok").to_string());
    Ok(UninstallReport {
        success: true,
        package_name: "pnpm".to_string(),
        dir: loc_used.dir.to_string_lossy().to_string(),
        output: last_out,
        items,
        // 成功 = 整组脚本与包目录都已不在（pnpm_still_present 核过），所以这里必为空。
        needs_elevation: Vec::new(),
    })
}

/// pnpm 删掉没有 —— **只看磁盘**，不看 npm 的退出码（见 [`uninstall_took_effect`]）。
///
/// 判据是「那一组文件里还剩不剩任何一个」：`npm install -g pnpm` 会写出
/// `pnpm` / `pnpm.cmd` / `pnpm.ps1` 三个脚本，只检查其中一个、而 npm 恰好漏删另一个的话，
/// 就会把「还在」判成「没了」（用户终端里 `where pnpm` 仍然看得见它）。
///
/// ⚠ 这里**必须用 `PNPM_SCRIPT_NAMES`（含 `.ps1`）逐个查，不能复用
/// [`pnpm_install_locations`]**：那个函数只认 `PNPM_SHIM_NAMES`（用于「定位 pnpm 在哪」，
/// 找到任意一个即可），拿它当复检判据就会漏掉被单独漏删的 `.ps1` —— 而那正是本函数
/// 存在的理由。第一版就是这么写的，CI 上当场被这条断言抓住。
///
/// 两种布局各查一遍（目录根部与同名子目录级）：pnpm 是 npm 装的还是独立装的，
/// 落点层级不同，但「整组是否清空」这条判据对两者一样。
fn pnpm_still_present(loc: &PnpmLocation) -> bool {
    // 包目录在 = 明确还在（这是最强的判据，npm 没删掉就是没删掉）
    if global_pkg_dir(&loc.dir.to_string_lossy(), "pnpm").exists() {
        return true;
    }
    // 脚本仍在（任一同组文件）= 还在
    PNPM_SCRIPT_NAMES.iter().any(|name| {
        loc.dir.join(name).is_file() || loc.dir.join("pnpm").join(name).is_file()
    })
}

/// 删掉**一个** pnpm 落点。返回 `(npm 输出, 逐条结果)`。
///
/// 命令**随 [`PnpmLayout`] 而变** —— 这是本次修复的核心（2026-10-07 真机现场）：
/// 之前无论 pnpm 怎么装的都只跑 `npm uninstall -g pnpm`，而 corepack / 官方独立安装版
/// 的 pnpm 根本不在 npm 全局目录里，那条命令只会回一句 `up to date` 并返回 0。
///
///   - [`PnpmLayout::NpmGlobal`]：脚本与包都在同一个 npm 全局目录 → `npm uninstall -g`，
///     再把 npm 漏删的脚本补掉（npm 偶尔只删 `pnpm.cmd` 而留下 `pnpm` / `pnpm.ps1`）。
///   - [`PnpmLayout::Standalone`]：不是 npm 装的（`PNPM_HOME` 布局）→ npm 帮不上忙，
///     按用户要求**连脚本带包一起删**。这里只删**认得出是 pnpm 的东西**：同组的那几个脚本
///     与 `node_modules\pnpm` / `node_modules\.bin\pnpm*`。`PNPM_HOME` 目录本身**不删**
///     —— 它可能还指着别的工具（corepack 的 shim 就在那里），删掉是超出授权的破坏。
///
/// **不返回 Err**：删不掉单个文件不是「这一步做不下去」，而是「这一项 failed」—— 事实由
/// `items` 如实带回去，调用方据此决定整体成功与否（`pnpm_still_present`）。npm 自己那条命令
/// 失败（超时 / 起不来）同样只作为输出文本记下：后面还有补删要做。
///
/// 返回值第三项 `denied` = **因权限不足而删不掉**的那些路径（`ErrorKind::PermissionDenied`）。
/// 它与「文件正被占用」必须分开：占用重试就有用，权限不足则只能靠提权 ——
/// 典型就是 `C:\Program Files\nodejs` 下的 pnpm（Node 的 MSI 当初能装进去，正是因为
/// 它走了 UAC 提权，而这一步没有，见 [`needs_elevation`]）。上层拿它决定要不要弹 UAC。
fn remove_pnpm_at(
    app: &AppHandle,
    npm: &str,
    loc: &PnpmLocation,
    cache: Option<&str>,
) -> (String, Vec<UninstallItem>, Vec<String>) {
    let dir_s = loc.dir.to_string_lossy().to_string();
    let mut items: Vec<UninstallItem> = Vec::new();
    let mut out = String::new();

    if loc.layout == PnpmLayout::NpmGlobal {
        // 先交给 npm（它知道依赖树该一起删掉），失败不中断 —— 后面还有补删。
        match run_npm_uninstall(npm, "pnpm", Some(&dir_s), cache) {
            Ok((_, o)) => out = o,
            Err(e) => out = e,
        }
    }

    // 无论哪种布局，都把「删完还在的文件」逐个补掉（npm 漏删 / 非 npm 装）。
    // 只删**本程序认定的 pnpm 文件名**，绝不对目录做递归删除。
    //
    // ⚠ 必须按**规范化后的路径**去重（Windows 大小写不敏感）：`pnpm.cmd` 与 `pnpm.CMD`
    // 指向同一个文件，真机现场（2026-10-07）里同一个文件因此被报了两次
    // 「拒绝访问」，紧接着第二个候选目录又把它整组重报一遍 —— 用户看到 8 条几乎一样的
    // 报错，真实原因只有一条（权限不足）。
    let mut leftovers: Vec<PathBuf> = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    // 闭包本身不需要 mut（它只调用 seen 的不可变方法，真正被改的是两个 &mut 参数）——
    // 写成 `let mut add` 会报 unused_mut。
    let add = |p: PathBuf, leftovers: &mut Vec<PathBuf>, seen: &mut Vec<String>| {
        if !p.exists() {
            return;
        }
        let key = p.to_string_lossy().to_lowercase();
        if !seen.contains(&key) {
            seen.push(key);
            leftovers.push(p);
        }
    };
    for name in PNPM_SCRIPT_NAMES {
        for base in [loc.dir.clone(), loc.dir.join("pnpm")] {
            add(base.join(name), &mut leftovers, &mut seen);
        }
    }
    add(global_pkg_dir(&dir_s, "pnpm"), &mut leftovers, &mut seen);
    // `node_modules\.bin` 里的 pnpm 转发脚本（独立安装版也会有）
    for name in ["pnpm", "pnpm.cmd", "pnpm.ps1"] {
        add(
            loc.dir.join("node_modules").join(".bin").join(name),
            &mut leftovers,
            &mut seen,
        );
    }

    let mut denied: Vec<String> = Vec::new();
    for p in leftovers {
        let kind = if p.is_dir() { "package" } else { "shims" }.to_string();
        let path = p.to_string_lossy().to_string();
        let res = if p.is_dir() {
            std::fs::remove_dir_all(&p)
        } else {
            std::fs::remove_file(&p)
        };
        let status = match res {
            Ok(()) => "removed",
            Err(e) => {
                // os error 5 = ERROR_ACCESS_DENIED。这与「文件正被占用」不同：
                // 占用是暂时的（重试有意义），权限不足是**这条路径根本不该由当前用户删**
                // （典型就是 `C:\Program Files\nodejs` 下的 pnpm —— Node 的 MSI 能装进来是
                // 因为它走了 UAC 提权，我们这步没有，见 `needs_elevation`）。
                // 收集起来交给上层决定要不要弹 UAC，而不是就地报一串「拒绝访问」。
                if e.kind() == std::io::ErrorKind::PermissionDenied {
                    denied.push(path.clone());
                }
                emit_log(
                    app,
                    "update",
                    i18n::fmt("log_uninstall_pnpm_file_fail", &[&path, &e.to_string()]),
                );
                "failed"
            }
        };
        items.push(UninstallItem {
            kind,
            path,
            status: status.to_string(),
            detail: String::new(),
        });
    }

    // 独立安装版删完之后，PNPM_HOME 下那个同名空子目录也回收掉（留着它，
    // 用户 `where pnpm` 仍会看到那个空目录，等于「卸载了但看着像没卸」——本次现场就是这个观感）。
    if loc.layout == PnpmLayout::Standalone {
        if let Some((status, detail)) = remove_dir_if_empty(&loc.dir.join("pnpm")) {
            items.push(UninstallItem {
                kind: "scope".to_string(),
                path: loc.dir.join("pnpm").to_string_lossy().to_string(),
                status: status.to_string(),
                detail: detail.unwrap_or_default(),
            });
        }
    }

    // ③ **npm 全局目录**收尾：pnpm 装在这个目录里时（向导一键安装走
    // `npm install -g pnpm`，正是这条路），上面删掉的 `node_modules\pnpm` 是个空壳目录，
    // 而 `node_modules` 只剩它 → 两者都删不掉。这里补一次与 DSH 同款的收尾。
    //
    // 只在 npm 全局布局下做：Standalone 布局的 loc.dir 是 `C:\Program Files\nodejs` 这类
    // **系统目录**，那里通常压根没有 `node_modules`，跑一遍纯属空转（而且探它本身
    // 就可能要权限）。判据是「这个目录下真的有 node_modules」，不必猜。
    if loc.layout == PnpmLayout::NpmGlobal && loc.dir.join("node_modules").is_dir() {
        items.extend(cleanup_pnpm_global_dir(&loc.dir));
    }

    (out, items, denied)
}

/// 卸载 pnpm 之后的**全局目录收尾**：回收空掉的 `node_modules\pnpm` 空壳与随之空掉的
/// `node_modules` 本身。
///
/// 不碰 `@deepseek-ai` scope —— 它由 DSH 那一步的收尾负责（见 [`cleanup_after_uninstall_items`]），
/// 两条路各管各的目录，报告里也会各记各的条目。`remove_dir_if_empty` 只删真空目录、
/// 不递归，所以 `node_modules` 里还有别人的包时一律保留（那正是它该有的行为）。
///
/// 幂等：第二次调用时目录要么已不存在、要么非空，两者都直接跳过 —— 所以 DSH 那一步
/// 已经跑过之后再跑一次完全无害。
fn cleanup_pnpm_global_dir(dir: &Path) -> Vec<UninstallItem> {
    // 脚本（pnpm / pnpm.cmd / pnpm.ps1 …）在 remove_pnpm_at 里已经删过了，
    // 这里仍然把同一组名字传进去当兜底 —— 万一那一步漏了某一个。
    // 刻意传的是 **pnpm 的**脚本名而不是 DSH_SHIM_NAMES：这条收尾只负责 pnpm，
    // 不该去动 `dsh.cmd`（它此时已随 DSH 卸载而消失，但语义上不归这儿管）。
    let shims: Vec<PathBuf> = PNPM_SCRIPT_NAMES.iter().map(|n| dir.join(n)).collect();
    let mut items = collect_leftover_files(dir, &shims);

    // `node_modules\pnpm` 空壳：npm 删包不删它（与 @deepseek-ai 同一个毛病）。
    let pkg_shell = dir.join("node_modules").join("pnpm");
    if let Some((status, detail)) = remove_dir_if_empty(&pkg_shell) {
        items.push(UninstallItem {
            kind: "package".to_string(),
            path: pkg_shell.to_string_lossy().to_string(),
            status: status.to_string(),
            detail: detail.unwrap_or_default(),
        });
    }

    // 再收一次 node_modules 本身：**顺序很关键** —— 上面刚把包空壳删掉，它这才变空。
    // collect_leftover_files 里那次判定时 pnpm 空壳还在，于是保留了 node_modules。
    if let Some((status, detail)) = remove_dir_if_empty(&dir.join("node_modules")) {
        items.push(UninstallItem {
            kind: "node_modules".to_string(),
            path: dir.join("node_modules").to_string_lossy().to_string(),
            status: status.to_string(),
            detail: detail.unwrap_or_default(),
        });
    }
    items
}

/// 这个路径是不是**当前用户不该直接写**的系统位置（`C:\Program Files` 及其之下）。
///
/// 为什么要专门判它：pnpm 由 corepack / 官方安装器装进 `C:\Program Files\nodejs` 时，
/// 当前用户**没有删除权**（真机现场 2026-10-07：四个文件全是 `os error 5`）。这时继续
/// 弹失败没有意义 —— 要么提权删，要么如实告诉用户「它需要管理员权限」并把命令给他。
/// 只认 `ProgramFiles` 这一个环境变量，不做更广的推断：判错的代价是**弹一次没用的 UAC**。
///
/// 与 `config.rs` 那条「本程序刻意不提权」的纪律不冲突：那里说的是**后台任务**
/// 不该被 UAC 弹窗卡住，而这里是一次**用户主动点击**的收尾动作 —— 与 Node 安装时
/// msiexec 弹 UAC 是同一个前提（用户在场、看得见、能取消）。
fn needs_elevation(path: &Path) -> bool {
    let Some(root) = std::env::var_os("ProgramFiles") else {
        return false;
    };
    let root = root.to_string_lossy().to_lowercase().replace('/', "\\");
    let p = path
        .to_string_lossy()
        .to_lowercase()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_string();
    // 必须是它的**真子目录**：光「在同一层」不算（Program Files 本身通常也要管理员，
    // 但把它算进来会让一条普通路径也去要权限）。
    p.len() > root.len() && p.starts_with(&(root + "\\"))
}

/// 以**管理员权限**重试卸载 pnpm（用户点了「以管理员身份重试」之后走这里）。
///
/// 为什么单独一条命令而不是给 `uninstall_pnpm` 加个 `elevate: bool`：
/// 提权路径的语义完全不同 —— 它不跑 npm、只删那几个**已经确定**的文件，
/// 而且必然弹一次 UAC。混进主流程会让「什么时候弹窗」取决于内部状态，
/// 用户就再也无法预期了。这里是一个**用户明确点出来的**动作。
///
/// `paths` 由前端原样带回来（就是上一次失败时 `needs_elevation` 里那些路径）。
/// 后端**不信任**入参：过一遍 [`crate::elevate::is_safe_target`] 白名单才动手 ——
/// 提权之后删文件是不受限的，这里是最后一道闸。
///
/// ⚠ 必须 `spawn_blocking`：**这是本项目里唯一一处要等用户交互的命令** —— UAC 对话框
/// 可能停在那儿几十秒，用户还要选「是 / 否」。直接在 async fn 里同步轮询会把
/// Tauri 的命令执行线程占住，前端整条 IPC 一起卡死（真机表现：弹窗上的按钮点了没反应、
/// 进度条不动，看起来像程序死了）。下到阻塞线程池后，主循环继续跑，
/// 「正在请求管理员权限…」那条日志也才能实时进日志面板。
#[tauri::command]
pub async fn uninstall_pnpm_elevated(
    app: AppHandle,
    paths: Vec<String>,
) -> Result<UninstallReport, String> {
    if crate::safe::is_active(&app) {
        return Err(i18n::t("err_safe_active_op").to_string());
    }
    let state = app.state::<AppState>();
    if state.updating.swap(true, Ordering::SeqCst) {
        return Err(i18n::t("err_task_busy").to_string());
    }
    let app2 = app.clone();
    let result = tauri::async_runtime::spawn_blocking(move || {
        uninstall_pnpm_elevated_inner(&app2, paths)
    })
    .await
    .map_err(|e| e.to_string())?;
    state.updating.store(false, Ordering::SeqCst);
    result
}

fn uninstall_pnpm_elevated_inner(
    app: &AppHandle,
    paths: Vec<String>,
) -> Result<UninstallReport, String> {
    let mut items: Vec<UninstallItem> = Vec::new();
    // 白名单在**提权之前**先查一遍，给出可读的错误，而不是提权完才发现路径不对。
    if !paths.iter().all(|p| crate::elevate::is_safe_target(p)) {
        return Err(i18n::t("err_uninstall_pnpm_bad_target").to_string());
    }

    set_status(app, "elevating", None);
    emit_log(app, "update", i18n::t("log_uninstall_pnpm_elevating").to_string());

    let outcome = crate::elevate::remove_paths_elevated(&paths);
    set_status(app, "idle", None);

    // 三态必须分开（混起来就是「报成功、其实没删」）：
    //   None      = 没能提权（用户在 UAC 上点了「否」，或 ShellExecute 失败）
    //   空结果     = 提权了但脚本没写回结果（超时）
    //   有结果     = 逐条如实列出
    let Some(out) = outcome else {
        emit_log(app, "update", i18n::t("log_uninstall_pnpm_elevate_denied").to_string());
        return Ok(UninstallReport {
            success: false,
            package_name: "pnpm".to_string(),
            dir: String::new(),
            output: String::new(),
            items: Vec::new(),
            needs_elevation: paths,
        });
    };

    for p in &out.removed {
        items.push(UninstallItem {
            kind: "shims".to_string(),
            path: p.clone(),
            status: "removed".to_string(),
            detail: String::new(),
        });
    }
    for (p, why) in &out.failed {
        emit_log(
            app,
            "update",
            // as_str()：参数表被统一成 `&dyn Display`，元素必须是 Sized；
            // `&String` 解引用得到的 `&str` 满足，但写成 `p`（`&String`）就会报 E0277
            // ——与本项目别处同一类坑（CI 上已犯过多次），这里显式收成 `&str`。
            i18n::fmt(
                "log_uninstall_pnpm_file_fail",
                &[&p.as_str(), &why.as_str()],
            ),
        );
        items.push(UninstallItem {
            kind: "shims".to_string(),
            path: p.clone(),
            status: "failed".to_string(),
            detail: why.clone(),
        });
    }

    // 成功判据仍是磁盘：提权脚本可能只删掉一部分（某个文件正被别的进程占用）。
    // 这里重新跑一遍完整探测 —— 脚本删过之后布局可能变了（同名子目录空掉）。
    detect::invalidate_cache();
    let still = detect::find_pnpm_cmd();
    let done = still.is_none();
    if done {
        // 提权成功后再收一次尾（幂等）：pnpm 装在自定义 npm 全局目录、且那一层需要
        // 管理员权限时（本项目当前不产生这种组合，但将来 install 路径变了就会），
        // 包空壳与 node_modules 的回收得有人做。目录推不出来就跳过 —— 宁可不做，
        // 也不能凭空猜一个目录去删。
        if let Some(dir) = npm_global_dir_of(&paths) {
            if dir.join("node_modules").is_dir() {
                let extra = cleanup_pnpm_global_dir(&dir);
                log_uninstall_cleanup_failures(app, &extra);
                items.extend(extra);
            }
        }
        emit_log(app, "update", i18n::t("log_uninstall_pnpm_ok").to_string());
    } else {
        emit_log(
            app,
            "update",
            i18n::fmt("log_uninstall_pnpm_giveup", &[&still.unwrap().to_string_lossy(), &String::new()]),
        );
    }

    Ok(UninstallReport {
        success: done,
        package_name: "pnpm".to_string(),
        dir: String::new(),
        output: String::new(),
        items,
        // 提权之后还删不掉的，不再是「需要提权」—— 那条路已经走过了，如实留空。
        needs_elevation: Vec::new(),
    })
}

/// 从「pnpm 的落点路径」反推它所在的 npm 全局目录。
///
/// 两种落点形态都要认：`…\<全局目录>\pnpm.cmd`（脚本直接躺在全局目录里）与
/// `…\<全局目录>\node_modules\pnpm`（包目录）。判据是**那一层确实有 node_modules** ——
/// 这是 npm 全局目录唯一可靠的外部特征，而 `C:\Program Files\nodejs` 这类 PNPM_HOME
/// 目录**没有**它，于是自然被排除在外（那种布局不需要收尾，见 cleanup_pnpm_global_dir）。
fn npm_global_dir_of(paths: &[String]) -> Option<PathBuf> {
    for p in paths {
        let path = Path::new(p);
        // `…\<g>\node_modules\pnpm` → 去掉最后两级
        let from_pkg = path
            .parent()
            .filter(|parent| parent.file_name().is_some_and(|n| n == "node_modules"))
            .and_then(|nm| nm.parent());
        if let Some(g) = from_pkg {
            if g.join("node_modules").is_dir() {
                return Some(g.to_path_buf());
            }
        }
        // `…\<g>\pnpm.cmd` → 去掉最后一级
        if let Some(g) = path.parent() {
            if g.join("node_modules").is_dir() {
                return Some(g.to_path_buf());
            }
        }
    }
    None
}

/// 完成首次运行引导：把当前（含自动检测补全的）配置写入 %APPDATA%\com.dsh.desktop\config.json。
/// 写入成功后 get_config.first_run 变为 false，向导不再出现。
#[tauri::command]
pub fn finish_setup(app: AppHandle) -> Result<ConfigReport, String> {
    let cfg = config::load(&app);
    config::save(&app, &cfg)?;
    // 引导完成后按用户配置同步一次 DSH 界面语言与外观（外观值此时已继承自
    // DSH 现有配置或默认 system，写回等价于确认，不会覆盖 DSH 现有主题）
    let prof = config::active_profile(&cfg.profile);
    let _ = config::sync_dsh_locale(&cfg.dsh_home_dir, &prof, &cfg.language);
    let _ = config::sync_dsh_theme(&cfg.dsh_home_dir, &prof, &cfg.appearance);
    log_launcher(&app, i18n::t("log_setup_done"));
    Ok(get_config(app))
}

/// 向导第一步「选择语言」：立即切换本进程与托盘文案，同步 DSH 的
/// 偏好（cordis.patch.yml；旧版 settings.yaml 一并写出），并把选择持久化到 ui-language sidecar（config.json 生成前
/// 的唯一载体；finish_setup 之后以 config.json 为准）。
/// 不写 config.json —— 否则 first_run 语义被破坏，用户中途中断重开后向导会消失。
#[tauri::command]
pub fn set_language(app: AppHandle, lang: String) -> Result<(), String> {
    let lang = if lang.eq_ignore_ascii_case("en") { "en".to_string() } else { "zh".to_string() };
    let cfg = config::load(&app);
    let old = cfg.language.clone();

    if let Err(e) = config::set_ui_language_override(&app, &lang) {
        log_launcher(&app, &i18n::fmt("err_lang_persist_fail", &[&e]));
    }
    // 家目录可能还不存在：sync_dsh_locale 内部会创建目录与文件，best-effort
    if let Err(e) = config::sync_dsh_locale(
        &cfg.dsh_home_dir,
        &config::active_profile(&cfg.profile),
        &lang,
    ) {
        log_launcher(&app, &i18n::fmt("err_locale_sync_fail", &[&e]));
    }
    i18n::set_lang(&lang);
    crate::rebuild_tray(&app);
    if old != lang {
        log_launcher(&app, &i18n::fmt("log_lang_changed", &[&lang]));
    }
    Ok(())
}

/// 首次运行向导「Node 版本过低」告警里的第三条路：用户明确选择保留这个版本、仍要尝试启动
/// （ignore = true）。ignore = false（清掉确认、恢复启动拦截）**目前没有界面入口** ——
/// 首选项里那一行连同勾选框已移除（Node 的版本/安装决定统一收在首次运行向导），
/// 这里保留该分支只是因为命令本身就是双向语义，将来要恢复入口不必再动后端。
///
/// 只写 config.json 的 `node_min_ack` 一个键（读取-修改-写回，同 last_url_enc 的做法），
/// 不动其它字段；前端也不走 save_config，避免整体写盘时把别的设置覆盖掉。
/// 记的是**当时那条下限**：以后程序把 NODE_MIN_VERSION 提高，比对不相等就会重新告警——
/// 「我接受 21 跑不了」不等于「我接受未来某条更高的下限也跑不了」。
#[tauri::command]
pub fn remember_node_min_version_notice(
    app: AppHandle,
    version: String,
    ignore: bool,
) -> Result<ConfigReport, String> {
    let detected = version.trim().to_string();
    let value = if ignore { detect::NODE_MIN_VERSION } else { "" };
    config::remember_node_min_ack(&app, value)?;
    let line = if ignore {
        i18n::fmt(
            "log_node_min_notice_remembered",
            &[
                &(if detected.is_empty() { "?".to_string() } else { detected }),
                &detect::NODE_MIN_VERSION_LABEL.to_string(),
            ],
        )
    } else {
        i18n::t("log_node_check_restored").to_string()
    };
    log_launcher(&app, &line);
    Ok(get_config(app))
}

// ---------- 单元测试 ----------
//
// 这里守的是 HIGH-1（JS 注入）的**第二道闸**：extract_local_url 的输入是 DSH 的
// stdout/stderr，属于不可信数据（模型回复、工具执行结果都会进这两个流），
// 而它解析出的地址会被交给内嵌 webview 加载。
// 第一道闸是 open_dsh_webview 里的 Webview::navigate()（URL 不再拼进 JS 字符串），
// 无法用纯函数测试覆盖；这个函数能，所以把这些行钉在这里防回归。
#[cfg(test)]
mod tests {
    use super::*;

    /// DeepSeek OCR 开关的词表必须与 py-bridge `deepseek_ocr_client.enabled()`
    /// 完全一致（1/on/true/yes，大小写不敏感、容空格）—— 两边漂移就会出现
    /// 「UI 说开了、引擎说没开」或反过来的谜。这条测试钉住对齐。
    #[test]
    fn deepseek_env_enabled_matches_the_python_side_vocabulary() {
        for v in ["on", "ON", " 1", "true", "Yes", "  YES "] {
            assert!(deepseek_env_enabled(v), "{v} 应视为启用");
        }
        for v in ["", "  ", "off", "0", "false", "no", "1.0", "one"] {
            assert!(!deepseek_env_enabled(v), "{v:?} 不应视为启用");
        }
    }

    /// 「卸载办公包」要卸的包集合：**办公库 + 桥接运行时**。
    ///
    /// 少了 `dsh-python-bridge` 会留下一个「代码目录没了、运行时还在」的半吊子；
    /// 多了任何一个**不在**基本清单里的包，都会顺手删掉用户自己装的东西
    /// （`pip uninstall` 只删点名的包，但点名单是我们写死的）。
    ///
    /// 这条测试钉住两件事：桥接运行时在集合里；集合与「基本安装」用的那个**一致**
    /// —— 两边不同步就会出现「装 A 卸 B」。
    #[test]
    fn the_office_uninstall_set_matches_the_basic_install_set() {
        let pkgs = basic_install_pkgs();
        assert!(
            pkgs.contains(&"dsh-python-bridge"),
            "桥接运行时必须一起卸掉，否则留下半个桥接"
        );
        assert!(pkgs.contains(&"markitdown"));
        assert!(pkgs.contains(&"mammoth"));
        assert!(pkgs.contains(&"pdfplumber"));
        // 基本安装也是这个集合：装什么就卸什么，不多不少
        assert_eq!(pkgs.len(), PY_BASIC_PKGS.len() + PY_BRIDGE_PKGS.len());
        // 扩展包**不在**里面 —— 卸办公包不该动 numpy/pandas
        for p in PY_EXTRA_PKGS {
            assert!(
                !pkgs.contains(&p),
                "扩展包不该被「卸载办公包」带走：{p}"
            );
        }
    }

    /// 「数据分析扩展包」**安装**清单：正好那 4 个，且**一个都不多**。
    ///
    /// 多一个就会误伤：比如把 `magika` 放进来 —— 它是裸 markitdown 的**硬依赖**，
    /// 删了它 markitdown 直接坏掉，用户的文档转换能力会无声地消失。
    #[test]
    fn the_extra_install_set_is_exactly_the_four_extras() {
        assert_eq!(PY_EXTRA_PKGS.len(), 4);
        for p in ["numpy", "pandas", "python-dateutil", "tzdata"] {
            assert!(PY_EXTRA_PKGS.contains(&p), "扩展包清单缺 {p}");
        }
        // 办公库一个都不该在这里
        for p in ["markitdown", "mammoth", "pdfplumber", "dsh-python-bridge"] {
            assert!(
                !PY_EXTRA_PKGS.contains(&p),
                "「安装扩展包」不该动办公包：{p}"
            );
        }
    }

    /// 「卸载数据分析扩展包」要卸的正好是 `PY_EXTRA_PKGS` **去掉 numpy** 的那三个。
    ///
    /// **numpy 绝不能进卸载名单**：它是裸 markitdown 的硬依赖（`magika → onnxruntime`
    /// 需要它），缺了它 `import onnxruntime` 抛 ImportError、裸 `import markitdown` 跟着
    /// 导入失败，`pip check` 也报 `onnxruntime requires numpy`。
    ///
    /// 这条测试同时钉住两边的**同步关系**：将来只改 `PY_EXTRA_PKGS` 而忘了改
    /// `PY_EXTRA_UNINSTALL_PKGS`（或反过来），这里立刻失败。
    #[test]
    fn the_extra_uninstall_set_is_extras_minus_numpy() {
        assert!(
            !PY_EXTRA_UNINSTALL_PKGS.contains(&"numpy"),
            "numpy 是 markitdown 的必需依赖，绝不能被「卸载扩展包」带走"
        );
        assert_eq!(PY_EXTRA_UNINSTALL_PKGS.len(), 3);

        let expected: Vec<&str> =
            PY_EXTRA_PKGS.iter().copied().filter(|p| *p != "numpy").collect();
        assert_eq!(
            PY_EXTRA_UNINSTALL_PKGS.to_vec(),
            expected,
            "卸载名单必须恰好等于安装名单去掉 numpy"
        );

        for p in ["pandas", "python-dateutil", "tzdata"] {
            assert!(
                PY_EXTRA_UNINSTALL_PKGS.contains(&p),
                "扩展包卸载清单缺 {p}"
            );
        }
        // 办公库一个都不该在这里
        for p in ["markitdown", "mammoth", "pdfplumber", "dsh-python-bridge"] {
            assert!(
                !PY_EXTRA_UNINSTALL_PKGS.contains(&p),
                "「卸载扩展包」不该动办公包：{p}"
            );
        }
    }

    /// 缓存路径：版本号必须进路径（按版本区分），同一根目录下不同版本互不影响。
    ///
    /// Python 安装包按版本发布，同一文件名在不同版本下是不同安装包 —— 不能用单一
    /// 固定文件名，否则「3.13 的缓存」会被当成「3.14 的缓存」复用。
    /// 文件名后缀随机器架构变（amd64 / arm64 / 无后缀），所以这里断言的是
    /// 「版本号进了文件名」与「不同版本落在不同文件上」，不把架构写死。
    #[test]
    fn python_installer_cache_path_is_version_scoped() {
        let base = Path::new(r"D:\dsh-cache");
        let p313 = python_installer_cache_path_from(base, "3.13.9");
        let p314 = python_installer_cache_path_from(base, "3.14.7");

        assert_eq!(
            p313,
            base
                .join("dsh-python")
                .join(detect::python_installer_file_name_for("3.13.9")),
            "缓存必须落在 dsh-python\\ 子目录，文件名带版本号"
        );
        assert_ne!(p313, p314, "不同版本必须落在不同缓存文件上");
        assert!(p313.starts_with(base), "缓存必须与 OnlyOffice 共用同一根目录");
        // 版本号确实进了文件名（而不是只靠目录区分）
        let name = p313.file_name().and_then(|n| n.to_str()).unwrap_or("");
        assert!(name.contains("3.13.9"), "文件名里应含版本号，实际：{name}");
    }

    /// 缓存命中判据：哈希一致 = 命中；哈希不符 / 体积越界 / 期望哈希缺失 = 不命中。
    ///
    /// 用真实文件跑（纯文件系统，不联网、不装包），覆盖任务要求的每一个分支。
    #[test]
    fn python_installer_cache_hit_matches_hash_and_size() {
        let dir = std::env::temp_dir().join(format!(
            "dsh-pycache-test-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let cache = dir.join("python-3.14.7-amd64.exe");

        // 写一份**体积小于下限**的文件：体积越界 → 不命中
        let small = vec![0u8; 1024];
        std::fs::write(&cache, &small).unwrap();
        assert!(
            !python_installer_cache_hit(&cache, &"deadbeef".repeat(8)),
            "体积越界必须判不命中"
        );

        // 写一份恰好在区间内的文件，用它的真实哈希判命中
        let payload = vec![7u8; (PY_INSTALLER_MIN_BYTES as usize)];
        std::fs::write(&cache, &payload).unwrap();
        let real = sha256_hex_of(&cache, PY_INSTALLER_MAX_BYTES).unwrap();

        assert!(
            python_installer_cache_hit(&cache, &real),
            "哈希一致必须判命中"
        );
        assert!(
            !python_installer_cache_hit(&cache, &"0".repeat(64)),
            "哈希不符必须判不命中"
        );
        assert!(
            !python_installer_cache_hit(&cache, ""),
            "期望哈希缺失必须判不命中"
        );

        // 文件不存在 → 不命中
        let missing = dir.join("nope.exe");
        assert!(
            !python_installer_cache_hit(&missing, &real),
            "缓存不存在必须判不命中"
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 入缓存往返：`store_python_installer_cache` 写出的文件哈希与源一致，
    /// 且 `.partial` 不残留。
    #[test]
    fn python_installer_cache_roundtrip_keeps_hash_and_leaves_no_partial() {
        let dir = std::env::temp_dir().join(format!(
            "dsh-pycache-roundtrip-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        let src = dir.join("python-3.14.7-amd64.exe");
        let cache = dir.join("dsh-python").join("python-3.14.7-amd64.exe");

        let payload = vec![3u8; (PY_INSTALLER_MIN_BYTES as usize)];
        std::fs::write(&src, &payload).unwrap();
        let src_hash = sha256_hex_of(&src, PY_INSTALLER_MAX_BYTES).unwrap();

        assert!(store_python_installer_cache(&cache, &src), "入缓存应当成功");
        assert!(cache.is_file(), "缓存文件应当存在");
        assert_eq!(
            sha256_hex_of(&cache, PY_INSTALLER_MAX_BYTES).unwrap(),
            src_hash,
            "缓存文件的哈希必须与源一致"
        );
        assert!(
            !cache.with_extension("partial").exists(),
            ".partial 临时文件不能残留"
        );
        // 再写一次到同一个缓存路径：已存在则覆盖，仍不留 .partial
        assert!(store_python_installer_cache(&cache, &src));
        assert!(!cache.with_extension("partial").exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// 缓存不可写时降级：`store_python_installer_cache` 返回 false 且不 panic，
    /// 源文件与安装流程都不受影响（缓存是优化，不是正确性依赖）。
    #[test]
    fn python_installer_cache_unwritable_degrades_without_panicking() {
        let dir = std::env::temp_dir().join(format!(
            "dsh-pycache-readonly-{}",
            std::process::id()
        ));
        let _ = std::fs::create_dir_all(&dir);
        // 缓存父目录指向一个**文件**，`create_dir_all` 必然失败
        let blocker = dir.join("blocker");
        std::fs::write(&blocker, b"not a dir").unwrap();
        let cache = blocker.join("python-3.14.7-amd64.exe");
        let src = dir.join("src.exe");
        std::fs::write(&src, b"payload").unwrap();

        assert!(
            !store_python_installer_cache(&cache, &src),
            "缓存目录不可写时必须返回 false（降级为不缓存）"
        );
        assert!(src.is_file(), "降级不得影响源文件");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extracts_plain_url() {
        assert_eq!(
            extract_local_url("dsh web: http://127.0.0.1:3080"),
            Some(("http://127.0.0.1:3080".to_string(), 3080))
        );
        assert_eq!(
            extract_local_url("[dsh] Local: http://localhost:3000/"),
            Some(("http://localhost:3000/".to_string(), 3000))
        );
    }

    #[test]
    fn keeps_token_query() {
        // next 频道会打印带会话令牌的地址，必须整串保留（丢掉查询串会 401）
        assert_eq!(
            extract_local_url("http://127.0.0.1:3080/?token=abc-DEF_123"),
            Some(("http://127.0.0.1:3080/?token=abc-DEF_123".to_string(), 3080))
        );
        assert_eq!(
            extract_local_url("http://127.0.0.1:3080/#/chat"),
            Some(("http://127.0.0.1:3080/#/chat".to_string(), 3080))
        );
    }

    /// HIGH-1 回归：报告里的构造是 URL 尾部一个 `\` 转义掉
    /// `window.location.replace('…')` 的闭合引号，后面 `);` 再追加任意 JS。
    /// 现在 `\` 必须在截断集里，URL 里不许有它存活。
    #[test]
    fn truncates_at_backslash_injection() {
        let got = extract_local_url(r"dsh web: http://127.0.0.1:3080/\);eval(1)//");
        assert_eq!(got, Some(("http://127.0.0.1:3080/".to_string(), 3080)));
        let (url, _) = got.unwrap();
        assert!(!url.contains('\\'), "URL 里不允许残留反斜杠");
        assert!(!url.contains(')') && !url.contains(';'), "注入语句的字符不应进入 URL");
    }

    #[test]
    fn truncates_at_quotes_backticks_and_angles() {
        for line in [
            "http://127.0.0.1:3080/'x",
            "http://127.0.0.1:3080/\"x",
            "http://127.0.0.1:3080/`x",
            "http://127.0.0.1:3080/<x",
            "http://127.0.0.1:3080/>x",
        ] {
            assert_eq!(
                extract_local_url(line),
                Some(("http://127.0.0.1:3080/".to_string(), 3080)),
                "应在特殊字符处截断：{line}"
            );
        }
    }

    #[test]
    fn truncates_at_whitespace_and_control_characters() {
        // 控制字符（含 CR/LF、NUL、ESC）同样不能进 URL：既防注入也防日志/URL 解析被搅乱。
        // 这两个判据分属谓词的两半：CR/LF/TAB 由 is_whitespace 命中，NUL/ESC 由 is_control 命中。
        for c in ['\r', '\n', '\t', '\u{0}', '\u{1b}'] {
            let line = format!("http://127.0.0.1:3080/{c}rest");
            assert_eq!(
                extract_local_url(&line),
                Some(("http://127.0.0.1:3080/".to_string(), 3080)),
                "应在控制字符处截断：{:?}",
                c
            );
        }
    }

    #[test]
    fn skips_noise_before_the_real_url() {
        assert_eq!(
            extract_local_url("port 3080 ready, see http://example.com:8080 then http://127.0.0.1:3080"),
            Some(("http://127.0.0.1:3080".to_string(), 3080))
        );
        assert_eq!(
            extract_local_url("localhost is not a url; http://LOCALHOST:8081/"),
            Some(("http://LOCALHOST:8081/".to_string(), 8081))
        );
    }

    #[test]
    fn rejects_non_local_and_portless_lines() {
        // 只认 127.0.0.1 / localhost，且必须带有效端口（0 不算）
        assert_eq!(extract_local_url("http://192.168.1.10:3080"), None);
        assert_eq!(extract_local_url("http://127.0.0.1.evil.example:3080"), None);
        assert_eq!(extract_local_url("http://127.0.0.1:0"), None);
        assert_eq!(extract_local_url("http://127.0.0.1"), None);
        assert_eq!(extract_local_url("http://127.0.0.1:99999"), None);
        assert_eq!(extract_local_url("no url on this line at all"), None);
    }

    // ---------- S0 端点闸：表驱动 ----------
    //
    // 这张表守的是「拿哪一条地址去发请求」这个判断。宽松一分，模型回显的一条地址就能
    // 把端点带到别的本机服务上去；严格一分，DSH 换一行 banner 就让优雅关闭永远不生效。
    // 所以通过项与拒绝项必须一一列出来，改动这里的任何一条都要先想清楚它属于哪一种。

    /// 43 字符 base64url（与 DSH 的 randomBytes(32) 同形）
    const TOK43: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

    #[test]
    fn parses_the_real_banner_shapes() {
        let ep = parse_listening_line(&format!("dsh web: http://127.0.0.1:3080/?token={TOK43}"))
            .expect("标准 banner 必须通过");
        assert_eq!(ep.host, "127.0.0.1");
        assert_eq!(ep.port, 3080);
        assert_eq!(ep.launch_token, TOK43);

        let ep = parse_listening_line(&format!("http://localhost:3000/?token={TOK43}"))
            .expect("localhost 必须通过（现有 extract_local_url 单测也认它）");
        assert_eq!(ep.host, "localhost");
        assert_eq!(ep.port, 3000);

        // 没有斜杠的形态（`http://host:port?token=…`）会被 extract_local_url 判成
        // 「端口不是数字」直接丢弃 —— 这不是本函数的规则，而是复用它的既有行为。
        // 真 banner 恒带 `/`，所以这里只钉住「不 panic、如实拒绝」。
        assert_eq!(
            parse_listening_line(&format!("http://127.0.0.1:3080?token={TOK43}")).err(),
            Some(EndpointError::NoCandidate)
        );
        // fragment 不参与判定
        assert!(
            parse_listening_line(&format!("http://127.0.0.1:3080/?token={TOK43}#/chat")).is_ok()
        );
    }

    // ---------- §14：页面地址的统一口径 ----------

    /// 硬性约束 5：这三条今天能加载，改完必须仍能加载。
    #[test]
    fn page_url_keeps_the_three_existing_shapes() {
        // banner 形态（带 43 字符 token）
        assert!(validate_page_url(&format!("http://127.0.0.1:3080/?token={TOK43}"), None).is_ok());
        // 裸地址（无 query）—— `extracts_plain_url` 一直接受它
        assert!(validate_page_url("http://localhost:3000/", None).is_ok());
        // 带 fragment —— `keeps_token_query` 一直接受它
        assert!(validate_page_url("http://127.0.0.1:3080/#/chat", None).is_ok());
    }

    #[test]
    fn page_url_rejects_out_of_scope_addresses() {
        let cases: Vec<(&str, UrlReject)> = vec![
            ("https://127.0.0.1:3080/", UrlReject::Scheme),
            ("http://192.168.1.5:3080/", UrlReject::Host),
            ("http://127.0.0.1:3080/?token=tooshort", UrlReject::Token),
            ("http://127.0.0.1:3080/?token=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&x=1", UrlReject::Query),
            ("http://127.0.0.1:3080/?tk=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", UrlReject::Query),
            ("http://user:pass@127.0.0.1:3080/", UrlReject::UserInfo),
            ("http://127.0.0.1/", UrlReject::Port),
        ];
        for (raw, want) in cases {
            assert_eq!(validate_page_url(raw, None).err(), Some(want), "应拒绝：{raw}");
        }
    }

    #[test]
    fn page_url_honours_expected_port() {
        // remembered_url_for 用 Some(port)：端口不符必须拒（复用上次地址时不能跨端口）
        assert_eq!(
            validate_page_url("http://127.0.0.1:9999/", Some(3080)).err(),
            Some(UrlReject::Port)
        );
        assert!(validate_page_url("http://127.0.0.1:3080/", Some(3080)).is_ok());
        // open_dsh_webview 用 None：接受别的端口的合法地址（安全模式 3081 也走这条）
        assert!(validate_page_url("http://127.0.0.1:3081/", None).is_ok());
    }

    #[test]
    fn rejects_bad_tokens() {
        let short = &TOK43[..42];
        let long = format!("{TOK43}A");
        for (line, why) in [
            (format!("http://127.0.0.1:3080/?token={short}"), "42 字符"),
            (format!("http://127.0.0.1:3080/?token={long}"), "44 字符"),
            (
                format!("http://127.0.0.1:3080/?token={}", "A".repeat(42) + "%"),
                "含 %",
            ),
            (
                format!("http://127.0.0.1:3080/?token={}", "A".repeat(42) + "+"),
                "含 +",
            ),
            (
                format!("http://127.0.0.1:3080/?token={}", "A".repeat(42) + "="),
                "含 =",
            ),
            ("http://127.0.0.1:3080/?token=".to_string(), "空 token"),
        ] {
            assert_eq!(
                parse_listening_line(&line).err(),
                Some(EndpointError::BadToken),
                "应拒绝（{why}）：{line}"
            );
        }
    }

    #[test]
    fn rejects_bad_query_and_path() {
        for (line, want, why) in [
            (
                format!("http://127.0.0.1:3080/?token={TOK43}&x=1"),
                EndpointError::BadQuery,
                "多一个参数",
            ),
            (
                format!("http://127.0.0.1:3080/?tk={TOK43}"),
                EndpointError::BadQuery,
                "键名不是 token",
            ),
            (
                format!("http://127.0.0.1:3080/?token={TOK43};a=1"),
                EndpointError::BadQuery,
                "分号分隔的第二段",
            ),
            ("http://127.0.0.1:3080".to_string(), EndpointError::BadQuery, "裸地址无 token"),
            (
                format!("http://127.0.0.1:3080/api?token={TOK43}"),
                EndpointError::BadPath,
                "path 不是 /",
            ),
        ] {
            assert_eq!(parse_listening_line(&line).err(), Some(want), "应拒绝（{why}）：{line}");
        }
    }

    #[test]
    fn rejects_non_loopback_and_https() {
        // 这些在 extract_local_url 那一步就没有候选了
        for line in [
            format!("https://127.0.0.1:3080/?token={TOK43}"),
            format!("http://192.168.1.5:3080/?token={TOK43}"),
            "no url on this line at all".to_string(),
        ] {
            assert_eq!(
                parse_listening_line(&line).err(),
                Some(EndpointError::NoCandidate),
                "应拒绝：{line}"
            );
        }
    }

    /// 真机现场（2026-10-29 desktop.log）：DSH 每次启动后都会打印一行
    /// `[llm-deepseek-account] model listing from https://api.deepseek.com/models loaded 2 model(s)`
    /// 而 `latch_endpoint_from_line` 每行都会走 —— 这行既没有 `http://` 也没有 loopback，
    /// 之前会被当成「被拒绝的地址行」记一条假警报，每个 DSH 代次一条，把真正的
    /// 「有地址行但校验失败」淹没。
    ///
    /// 这个用例钉住两件事：①这行确实解析不出端点（NoCandidate）；②它不含 `http://`，
    /// 因此会被 `latch_endpoint_from_line` 的便宜筛选挡在门外，不会产生任何日志。
    #[test]
    fn real_world_noise_line_is_not_an_address_line() {
        let noise = "[2026-10-29T07:59:44.241Z] [llm-deepseek-account] model listing from https://api.deepseek.com/models loaded 2 model(s), skipped 0 row(s)";
        assert_eq!(parse_listening_line(noise).err(), Some(EndpointError::NoCandidate));
        assert!(
            !noise.contains("http://"),
            "这行不该含 http:// —— 正是靠这一点把它与真地址行区分开"
        );

        // 对照：真 banner 含 http://，必须通过筛选继续解析
        let banner = format!("dsh web: http://127.0.0.1:3080/?token={TOK43}");
        assert!(banner.contains("http://"));
        assert!(parse_listening_line(&banner).is_ok());
    }

    #[test]
    fn rejects_two_valid_candidates_as_ambiguous() {
        let line = format!(
            "dsh web: http://127.0.0.1:3080/?token={TOK43} and also http://localhost:3081/?token={TOK43}"
        );
        assert_eq!(parse_listening_line(&line).err(), Some(EndpointError::Ambiguous));

        // 一条合法 + 一条不带 token 的：只有前者过得了字段校验，不算歧义。
        // （日志里回显一个健康检查地址是正常现象，不能因此废掉真 banner。）
        let mixed = format!("dsh web: http://127.0.0.1:3080/?token={TOK43} probe http://127.0.0.1:3080/health");
        let ep = parse_listening_line(&mixed).expect("一条合法候选就够");
        assert_eq!(ep.port, 3080);
    }

    #[test]
    fn trailing_backslash_falls_back_to_high1_truncation() {
        // HIGH-1 的注入样本：`\` 必须在 extract_local_url 那一步截断，
        // 截断后剩下的 `/?token=<43>` 仍是一个合法端点（这才是「退回截断结果」）。
        let line = format!(r"dsh web: http://127.0.0.1:3080/?token={TOK43}\);eval(1)//");
        let ep = parse_listening_line(&line).expect("截断后仍应解析成功");
        assert_eq!(ep.port, 3080);
        assert_eq!(ep.launch_token, TOK43);
        assert!(!ep.launch_token.contains('\\'));
        assert!(!ep.launch_token.contains(')'));

        // 截断把 token 切残了（这里 `\` 落在 token 中间）→ 如实拒绝，不崩溃
        let broken = format!(r"http://127.0.0.1:3080/?token={}\{}", &TOK43[..20], &TOK43[20..]);
        assert_eq!(parse_listening_line(&broken).err(), Some(EndpointError::BadToken));
    }

    #[test]
    fn skips_invalid_candidates_before_the_real_one() {
        // 前面的候选（https、外网地址、无端口）都在 extract_local_url 里被跳过，
        // 循环推进必须按**已匹配那一段**走，否则同一个候选会被重复计数成「歧义」。
        let line = format!(
            "see https://example.com and http://192.168.1.5:9 then http://127.0.0.1:3080/?token={TOK43}"
        );
        let ep = parse_listening_line(&line).expect("应跳过噪声找到真候选");
        assert_eq!(ep.port, 3080);
    }

    // ---------- S3：HTTP 回包解析（纯函数，喂字节数组，不开 socket） ----------

    #[test]
    fn parses_303_with_set_cookie() {
        let raw = b"HTTP/1.1 303 See Other\r\n\
                    location: /\r\n\
                    set-cookie: dsh-auth-abc123=XYZ-_9; Path=/; HttpOnly; SameSite=Lax\r\n\
                    content-length: 0\r\n\r\n";
        let reply = parse_http_reply(raw).expect("应解析成功");
        assert_eq!(reply.status, 303);
        assert_eq!(reply.set_cookie.as_deref(), Some("dsh-auth-abc123=XYZ-_9"));
    }

    #[test]
    fn parses_404_without_body() {
        // 今天的预期结果：/api/desktop/shutdown 还不存在。必须能读出 404 才谈得上
        // 「立刻放弃优雅阶段」—— 读不出来就会白等到超时。
        let reply = parse_http_reply(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\n\r\n")
            .expect("404 也是合法回包");
        assert_eq!(reply.status, 404);
        assert_eq!(reply.set_cookie, None);
    }

    #[test]
    fn rejects_garbage_and_short_reads() {
        // 连接被拒 / 读到空字节：没有任何可解析的内容
        assert_eq!(parse_http_reply(b""), None);
        assert_eq!(parse_http_reply(b"not http at all\r\n\r\n"), None);
        // 状态行只写了一半（读超时的典型现场）
        assert_eq!(parse_http_reply(b"HTTP/1.1 2"), None);
    }

    #[test]
    fn tolerates_headers_split_across_reads() {
        // 分片到达时上层会先拼完再解析；这里证明拼完之后的形态是可解析的
        let mut raw = Vec::new();
        raw.extend_from_slice(b"HTTP/1.1 202 Accepted\r\nset-cookie: dsh-auth-z=1; Path=/");
        raw.extend_from_slice(b"\r\n\r\n");
        let reply = parse_http_reply(&raw).expect("应解析成功");
        assert_eq!(reply.status, 202);
        assert_eq!(reply.set_cookie.as_deref(), Some("dsh-auth-z=1"));
    }

    #[test]
    fn cookie_pair_strips_attributes() {
        assert_eq!(
            cookie_pair("dsh-auth-x=abc; Path=/; Max-Age=2592000").as_deref(),
            Some("dsh-auth-x=abc")
        );
        assert_eq!(cookie_pair("dsh-auth-x=abc").as_deref(), Some("dsh-auth-x=abc"));
        assert_eq!(cookie_pair("novalue"), None);
        assert_eq!(cookie_pair("=onlyvalue"), None);
        assert_eq!(cookie_pair("name="), None);
    }

    /// 真开 socket 的集成测试：**本地手动跑**（`cargo test -- --ignored`）。
    ///
    /// 默认忽略的原因：它要绑一个本机端口并在测试线程里扮演 HTTP 服务端，
    /// 在 CI / 沙箱里既可能被防火墙拦，也可能与同机其他进程抢端口 ——
    /// 而上面那几个纯函数用例已经覆盖了「字节数组 → 状态码 + cookie」的全部逻辑。
    #[test]
    #[ignore = "本地手动跑：需要绑本机端口"]
    fn http_once_reads_a_real_reply() {
        use std::io::Write;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("绑本机端口");
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            if let Ok((mut sock, _)) = listener.accept() {
                let _ = sock.write_all(
                    b"HTTP/1.1 303 See Other\r\nset-cookie: dsh-auth-t=tok; Path=/\r\n\r\n",
                );
            }
        });

        let ep = DshEndpoint {
            host: "127.0.0.1".to_string(),
            port,
            launch_token: TOK43.to_string(),
        };
        // 超时给宽：这条用例跑在本机，慢的是测试线程的调度，不是被测逻辑。
        // 生产路径的 800 ms 由 HTTP_TIMEOUT 决定，这里不重复验证它。
        let reply = http_once(
            &ep,
            "GET",
            &format!("/?token={TOK43}"),
            None,
            Duration::from_secs(5),
        )
        .expect("应拿到回包");
        assert_eq!(reply.status, 303);
        assert_eq!(reply.set_cookie.as_deref(), Some("dsh-auth-t=tok"));
        let _ = server.join();
    }

    // ---------- L-4：手写 SHA-256 的入库向量 ----------
    //
    // `sha256_hex` 的注释一直写着「按 FIPS 180-4 三个标准测试向量核对过」，但那些核对
    // 从来没进过仓库 —— 等于任何人都可能在不知情的情况下把它改坏，而 CI 毫无感知。
    // 这个函数守的是「下载到的 Node 安装包究竟是不是官方那一个」，一旦改坏，
    // 完整性校验就形同虚设（比不校验更糟：它还在显示「已校验」）。所以把向量测试入库，
    // 是允许这段手写密码学原语留在仓库里的前提条件。

    /// FIPS 180-4 附录 B 的标准测试向量。
    #[test]
    fn sha256_fips180_4_standard_vectors() {
        // B.1 空消息：纯粹考验初始常量与填充
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        // B.2 短消息
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        // B.3 448 位（56 字节）消息：正好卡在「补完 0x80 需要再开一个块」的边界上，
        // 填充逻辑最容易写错的位置就是这里
        assert_eq!(
            sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
        // 官方第 3 个向量：一百万个 'a'。多块 + 大长度，顺带证明长度字段用的是**位**不是字节
        assert_eq!(
            sha256_hex(&vec![b'a'; 1_000_000]),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    /// 填充边界的逐长度回归。FIPS 的向量只落在 0 / 3 / 56 / 1000000 字节上，
    /// 而填充 bug 恰恰爱藏在 55↔56（补 0x80 后是否要开新块）与 63/64/65（块边界）附近。
    /// 期望值由 Python `hashlib.sha256` 独立生成 —— 与这份手写实现没有共同来源，
    /// 所以能真正起到互证作用，而不是「用自己校验自己」。
    #[test]
    fn sha256_padding_boundaries() {
        for (len, want) in [
            (1usize, "ca978112ca1bbdcafac231b39a23dc4da786eff8147c4e72b9807785afee48bb"),
            (55, "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318"),
            (56, "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a"),
            (57, "f13b2d724659eb3bf47f2dd6af1accc87b81f09f59f2b75e5c0bed6589dfe8c6"),
            (63, "7d3e74a05d7db15bce4ad9ec0658ea98e3f06eeecf16b4c6fff2da457ddc2f34"),
            (64, "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb"),
            (65, "635361c48bb9eab14198e76ea8ab7f1a41685d6ad62aa9146d301d4f17eb0ae0"),
            (119, "31eba51c313a5c08226adf18d4a359cfdfd8d2e816b13f4af952f7ea6584dcfb"),
            (120, "2f3d335432c70b580af0e8e1b3674a7c020d683aa5f73aaaedfdc55af904c21c"),
            (128, "6836cf13bac400e9105071cd6af47084dfacad4e5e302c94bfed24e013afb73e"),
        ] {
            assert_eq!(sha256_hex(&vec![b'a'; len]), want, "{len} 字节");
        }
    }

    /// 输出形态：64 位**小写**十六进制。下游是纯文本比对（`SHASUMS256.txt` 里就是小写），
    /// 谁把它改成大写、加前缀或换成带分隔符的写法，校验会**全部**失败 —— 这类退化必须有测试兜着。
    #[test]
    fn sha256_output_shape() {
        let h = sha256_hex(b"abc");
        assert_eq!(h.len(), 64);
        assert!(h.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)));
        assert_eq!(h, h.to_ascii_lowercase());
    }

    // ---------- M-4：下载来源守卫与 PowerShell 命令编码 ----------

    #[test]
    fn node_dist_url_guard_accepts_only_official_dist() {
        assert!(is_node_dist_url("https://nodejs.org/dist/v22.23.2/node-v22.23.2-x64.msi"));
        assert!(is_node_dist_url("https://nodejs.org/dist/v22.23.2/SHASUMS256.txt"));
        assert!(is_node_dist_url("https://nodejs.org/dist/latest-v22.x/SHASUMS256.txt"));
        // 协议降级
        assert!(!is_node_dist_url("http://nodejs.org/dist/v22.23.2/SHASUMS256.txt"));
        // 前缀伪装 / 换个主机
        assert!(!is_node_dist_url("https://nodejs.org.evil.example/dist/SHASUMS256.txt"));
        assert!(!is_node_dist_url("https://evil.example/nodejs.org/dist/x"));
        assert!(!is_node_dist_url("https://nodejs.org/download/x"));
        // scheme/host 在 URL 语义上不区分大小写，但这里刻意只认规范写法：
        // 所有地址都由 detect.rs 用同一个常量前缀拼出，出现变体就说明有人绕过了构造路径
        assert!(!is_node_dist_url("HTTPS://nodejs.org/dist/x"));
        assert!(!is_node_dist_url(""));
    }

    /// 滚动目录必须带 `.x`：`dist/latest-v24` 是 404（实测 File not found），
    /// 而 404 的后果不是「探测失败」这么轻 —— 会悄悄退化成固定版本，
    /// 并让下载器走 PowerShell 回退（用户看到一个来路不明的「允许打开 PowerShell」弹窗）。
    #[test]
    fn lts_manifest_url_keeps_the_dot_x_directory() {
        let u = detect::node_shasums_url();
        assert_eq!(
            u,
            format!(
                "https://nodejs.org/dist/latest-v{}.x/SHASUMS256.txt",
                detect::NODE_LTS_LINE
            )
        );
        assert!(u.contains(".x/"), "滚动目录必须带 .x：{u}");
        assert!(is_node_dist_url(&u));
    }

    // ---------- 首选项「Python 环境」块：解析与守卫的纯函数 ----------

    /// 下载页版本解析：只认 `Download Python X.Y.Z`（恰好三段）。
    /// 预发布（`3.15.0rc1`）与残缺值（`3.15 pre`）一律拒绝 —— 拼出的 URL 必然 404，
    /// 宁可走固定回退版本，也不要让安装在下载这一步才失败。
    #[test]
    fn downloads_page_version_parser_is_picky() {
        assert_eq!(
            find_python_version_in_downloads_page(r#"<a href="/downloads/">Download Python 3.14.7</a>"#)
                .as_deref(),
            Some("3.14.7")
        );
        assert_eq!(
            find_python_version_in_downloads_page("Download Python 3.15.0rc1"),
            None
        );
        assert_eq!(find_python_version_in_downloads_page("Download Python 3.15 pre"), None);
        // 第一条匹配不合格时要继续往后找下一条，而不是就此放弃
        assert_eq!(
            find_python_version_in_downloads_page(
                "Download Python 3.15 pre … Download Python 3.14.7"
            )
            .as_deref(),
            Some("3.14.7")
        );
        assert_eq!(find_python_version_in_downloads_page("nothing here"), None);
        assert_eq!(find_python_version_in_downloads_page(""), None);
    }

    /// 下载内容的解码两道防线（python.org 发布页实测踩过的坑，见 decode_download_bytes）：
    /// 裸 gzip 要被认成「没解压」，个别坏字节不能让整份文本作废。
    #[test]
    fn decode_download_bytes_flags_gzip_and_tolerates_bad_utf8() {
        // gzip 魔数：curl 不带 --compressed 时，python.org 发布页落盘文件的前两字节
        assert!(decode_download_bytes(&[0x1f, 0x8b, 0x08, 0x00]).is_err());
        // 明文原样返回
        assert_eq!(
            decode_download_bytes("<tr><td>x</td></tr>".as_bytes()).unwrap(),
            "<tr><td>x</td></tr>"
        );
        // 单个非 UTF-8 字节：换 U+FFFD，前后的可用内容必须保留下来
        let out = decode_download_bytes(&[b'a', 0xff, b'b']).unwrap();
        assert_eq!(out, "a\u{fffd}b");
        // U+FFFD 不是 ASCII —— 提取关口认的 <tr> / 六十四位十六进制伪造不出来
        assert!(!out.contains('<'));
    }

    /// 发布页哈希抽取：只在**文件自己那一行**里找恰好 64 位的十六进制串。
    /// 找不到就返回 None（调用方中止安装），绝不能把隔壁文件的哈希算到自己头上 ——
    /// 那会让校验必然失败、或者更糟：让用户以为文件被篡改。
    #[test]
    fn release_page_sha256_comes_from_the_files_own_row() {
        let f = "python-3.14.7-amd64.exe";
        let h = "a".repeat(64);
        let other = "b".repeat(64);
        let html = format!(
            "<tr><td><a href=\"/ftp/python/3.14.7/{f}\">{f}</a></td><td>Windows</td><td>{h}</td></tr>\
             <tr><td>python-3.14.7-arm64.exe</td><td>{other}</td></tr>",
        );
        assert_eq!(extract_sha256_for_file(&html, f).as_deref(), Some(h.as_str()));

        // 自己那行没有哈希 → None（隔壁那行的 64 位 hex 不算数）
        let html = format!("<tr><td>{f}</td><td>no hash here</td></tr><tr><td>{other}</td></tr>");
        assert_eq!(extract_sha256_for_file(&html, f), None);

        // 不是 64 位就不是 SHA-256：63 位、65 位都要拒绝
        let short = "c".repeat(63);
        let html = format!("<tr><td>{f}</td><td>{short}</td></tr>");
        assert_eq!(extract_sha256_for_file(&html, f), None);
        let long = "d".repeat(65);
        let html = format!("<tr><td>{f}</td><td>{long}</td></tr>");
        assert_eq!(extract_sha256_for_file(&html, f), None);

        // 文件根本不在页面上 → None
        assert_eq!(extract_sha256_for_file("<tr><td>other.exe</td></tr>", f), None);
        assert_eq!(extract_sha256_for_file("", f), None);
    }

    /// 真实页面结构：python.org 把哈希切成两段 `<span class="checksum-half">`，
    /// 每 16 位再插一个 `<wbr>` —— 原始 HTML 里没有连续的 64 位十六进制。
    /// 剥掉标签必须能拼回完整哈希；否则 gzip 那关一过，紧接着就会报「找不到 SHA-256」。
    #[test]
    fn release_page_hash_survives_wbr_split_in_real_markup() {
        let f = "python-3.14.7-amd64.exe";
        let h = "9d9eb2709ef81bf5cd30db3c2096bdbc4ea10087c22e62f27d356b36f6ae9649";
        // 与 python.org 发布页的实际输出同构（行结构、标签名、切法都照抄）
        let real = format!(
            "<tr>\
             <td><a href=\"https://www.python.org/ftp/python/3.14.7/{f}\">Windows installer</a></td>\
             <td>Windows</td><td>Recommended</td><td>31.7 MB</td>\
             <td><code class=\"checksum\">\
             <span class=\"checksum-half\">{a}<wbr>{b}</span>\
             <wbr><span class=\"checksum-half\">{c}<wbr>{d}</span>\
             </code></td>\
             </tr>",
            a = &h[0..16],
            b = &h[16..32],
            c = &h[32..48],
            d = &h[48..64],
        );
        assert_eq!(extract_sha256_for_file(&real, f).as_deref(), Some(h));
        // 没有哈希的行仍然是 None（剥标签不会凭空造出 64 位串）
        let no_hash = format!("<tr><td>{f}</td><td>31.7 MB</td></tr>");
        assert_eq!(extract_sha256_for_file(&no_hash, f), None);
    }

    /// Python 这一侧的下载来源守卫（与 nodejs.org/dist 同一尺度）。
    #[test]
    fn python_url_guard_allows_only_python_org() {
        assert!(is_python_download_url(
            "https://www.python.org/ftp/python/3.14.7/python-3.14.7-amd64.exe"
        ));
        assert!(is_python_download_url("https://www.python.org/downloads/"));
        assert!(is_python_download_url(
            "https://www.python.org/downloads/release/python-3147/"
        ));
        // 协议降级 / 前缀伪装 / 少个 www 都不放行（构造路径只会产出规范写法）
        assert!(!is_python_download_url("http://www.python.org/ftp/python/x"));
        assert!(!is_python_download_url(
            "https://www.python.org.evil.example/ftp/python/x"
        ));
        assert!(!is_python_download_url("https://python.org/ftp/python/x"));
        assert!(!is_python_download_url(""));
        // 两个守卫互不放行对方的地址；is_allowed_download_url 是并集
        assert!(!is_python_download_url("https://nodejs.org/dist/v22.23.2/SHASUMS256.txt"));
        assert!(!is_node_dist_url("https://www.python.org/downloads/"));
        assert!(is_allowed_download_url("https://nodejs.org/dist/v22.23.2/SHASUMS256.txt"));
        assert!(is_allowed_download_url(
            "https://www.python.org/ftp/python/3.14.7/python-3.14.7-amd64.exe"
        ));
        assert!(!is_allowed_download_url("https://evil.example/python-3.14.7-amd64.exe"));
    }

    /// 安装包 / 发布页地址都由**同一处**版本号推导，且必须落在守卫白名单里。
    #[test]
    fn python_urls_are_built_from_one_source() {
        let file = detect::python_installer_file_name_for("3.14.7");
        assert!(file.starts_with("python-3.14.7"), "{file}");
        assert!(file.ends_with(".exe"), "{file}");

        let url = detect::python_installer_url_for("3.14.7");
        assert!(url.starts_with("https://www.python.org/ftp/python/3.14.7/python-3.14.7"));
        assert!(url.ends_with(".exe"), "{url}");
        assert!(is_python_download_url(&url));

        // 发布页路径里的版本号是「去掉点」的 python-3147 形式
        assert_eq!(
            detect::python_release_page_url_for("3.14.7"),
            "https://www.python.org/downloads/release/python-3147/"
        );
        assert!(is_python_download_url(&detect::python_release_page_url_for("3.14.7")));
    }

    /// `INSTALLDIR` 令牌必须是「引号包住值」，**不能**是「整段加引号」。
    /// 后者正是 `Command::arg` 遇到空格时的自动行为，会被 msiexec 判为非法命令行
    /// （退出码 1639 + 一个跟 Node 无关的对话框，Node 一个字节都装不上）。
    /// 这条断言同时守住「别把它改回 `cmd.arg(format!("INSTALLDIR={}", d))`」。
    #[test]
    fn install_dir_token_quotes_only_the_value() {
        assert_eq!(
            install_dir_token(r"C:\Program Files\nodejs"),
            r#"INSTALLDIR="C:\Program Files\nodejs""#
        );
        assert_eq!(install_dir_token(r"D:\nodejs"), r#"INSTALLDIR="D:\nodejs""#);
        // 反面：整段加引号的形态（= Command::arg 的产出）不允许再出现
        assert_ne!(
            install_dir_token(r"C:\Program Files\nodejs"),
            "\"INSTALLDIR=C:\\Program Files\\nodejs\""
        );
    }

    #[test]
    fn powershell_command_encoding_is_base64_utf16le() {
        // 空脚本 → 空 base64（编码器自身的边界）
        assert_eq!(encode_powershell_command(""), "");
        // UTF-16LE 是「每个 ASCII 字符后跟一个 0x00」，用最短样本把这条钉死；
        // 若有人误改成 UTF-8 或本机 ANSI 代码页，PowerShell 会直接报错退出
        assert_eq!(encode_powershell_command("A"), "QQA=");
        assert_eq!(encode_powershell_command("AB"), "QQBCAA==");
        assert_eq!(encode_powershell_command("ABC"), "QQBCAEMA");
        // 非 ASCII 必须按 UTF-16 码元走（'中' = 0x4E2D → 小端字节 2D 4E）
        assert_eq!(encode_powershell_command("中"), "LU4=");
        assert_eq!(
            encode_powershell_command("Hello, 世界"),
            "SABlAGwAbABvACwAIAAWTkx1"
        );
        // 编码结果必须是合法 base64（长度 4 的倍数 + 受限字符集），否则 PowerShell 直接拒绝
        for s in ["", "a", "ab", "abc", "abcd", "Hello, 世界", "$x = 'y'; 'z'"] {
            let e = encode_powershell_command(s);
            assert_eq!(e.len() % 4, 0, "{s:?}");
            assert!(e
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '='));
        }
        // 这正是 M-4 要的效果：命令行上只剩不透明的 base64，
        // 引号 / `$` / `;` / 反引号一个都不剩，也就没东西可供「逃逸」。
        let dangerous = encode_powershell_command("$ProgressPreference='SilentlyContinue'; `rm` 'x'");
        for c in ['\'', '$', ';', '`', '"'] {
            assert!(!dangerous.contains(c), "编码结果里不该出现 {c:?}");
        }
    }

    #[test]
    fn ps_single_quote_doubles_quotes() {
        assert_eq!(ps_single_quote("plain"), "plain");
        assert_eq!(ps_single_quote("O'Brien"), "O''Brien");
        assert_eq!(ps_single_quote("a''b"), "a''''b");
        assert_eq!(ps_single_quote(""), "");
        // 这个函数不幂等，且**不该**幂等：再跑一次会继续翻倍。
        // 把语义（一次替换 = 一次转义）钉在这里，防止有人误加「防重复」分支。
        assert_eq!(ps_single_quote(&ps_single_quote("'")), "''''");
    }

    // ---------- L-5：用系统浏览器打开链接 ----------

    #[test]
    fn rundll32_path_prefers_system32() {
        // 有 SystemRoot 就用绝对路径：CreateProcess 会先搜「当前目录」，
        // 裸名等于允许被启动器 cwd 里的同名 exe 顶替
        assert_eq!(
            rundll32_in(Some(r"C:\Windows")),
            PathBuf::from(r"C:\Windows\System32\rundll32.exe")
        );
        // 环境变量两边带空白（真的会有人这么设）
        assert_eq!(
            rundll32_in(Some("  C:\\Windows  ")),
            PathBuf::from(r"C:\Windows\System32\rundll32.exe")
        );
        // 拿不到 / 空白 → 退回裸名，交给 CreateProcess 自己找
        assert_eq!(rundll32_in(None), PathBuf::from("rundll32.exe"));
        assert_eq!(rundll32_in(Some("")), PathBuf::from("rundll32.exe"));
        assert_eq!(rundll32_in(Some("   ")), PathBuf::from("rundll32.exe"));
    }

    // ---------- 工具栏模式 → 内容区顶部偏移 ----------

    /// 四种组合的完整矩阵。这里要钉住两件事：
    /// ① 自动隐藏且收起时内容区顶部为 0（内容真的占满整窗 —— 功能的全部意义）；
    /// ② 安全模式下无论配置写什么、收起标志是什么，都必须是 TOOLBAR_H（硬约束：
    ///    安全模式的退出入口长在工具栏上，藏起来等于把用户困住）。
    #[test]
    fn content_offset_follows_mode_and_safe_mode() {
        // 固定显示：始终让出一个工具栏高度，收起标志无效
        assert_eq!(content_offset_for("pinned", false, false), TOOLBAR_H);
        assert_eq!(content_offset_for("pinned", false, true), TOOLBAR_H);
        // 自动隐藏：展开时下移一个工具栏高度，收起时顶到 0
        assert_eq!(content_offset_for("auto", false, false), TOOLBAR_H);
        assert_eq!(content_offset_for("auto", false, true), 0.0);
        // 安全模式：任何模式下都强制固定显示（含"自动隐藏 + 收起"这种最危险组合）
        assert_eq!(content_offset_for("auto", true, true), TOOLBAR_H);
        assert_eq!(content_offset_for("auto", true, false), TOOLBAR_H);
        assert_eq!(content_offset_for("pinned", true, true), TOOLBAR_H);
        // 未知模式串按固定显示处理（与 config::normalize_toolbar_mode 的回落一致）
        assert_eq!(content_offset_for("", false, true), TOOLBAR_H);
        assert_eq!(content_offset_for("auto-hide", false, true), TOOLBAR_H);
    }

    /// 触发条高度必须与前端 CSS / main.js 里的同名常量一致，而这里只能钉住 Rust 侧
    /// 的一个事实：它是个正数且远小于工具栏高度（否则"热区"会盖住半个工具栏）。
    #[test]
    fn hot_zone_is_a_thin_band_above_the_toolbar() {
        assert!(TOOLBAR_HOT_ZONE > 0.0);
        assert!(TOOLBAR_HOT_ZONE < TOOLBAR_H / 2.0);
    }

    /// 内容区高度**必须**等于「客户区高 - 顶部偏移」，让「顶边 + 高度」正好落在客户区底边。
    ///
    /// ⚠️ 这个方向曾经写反过（把高度写成整窗高），用户实测复现「固定模式下底部被切掉」。
    /// 上一版这个测试**根本没调用被测函数**：它把 `client_h = 640.0` 写成字面量，再断言
    /// `rect_h == client_h`，于是代码写反时照样全绿 —— CI 拦不住就是栽在这。
    /// 现在改为直接调用 `content_height`（`main_content_rect` 用的就是它）。
    #[test]
    fn content_height_is_the_client_height_minus_the_toolbar_offset() {
        let client_h = 640.0_f64;
        for (mode, safe, hidden) in [
            ("pinned", false, false),
            ("pinned", false, true),
            ("auto", false, false),
            ("auto", false, true),
            ("auto", true, false),
            ("auto", true, true),
        ] {
            let top = content_offset_for(mode, safe, hidden);
            let h = content_height(client_h, top);
            assert_eq!(
                h,
                client_h - top,
                "（{mode}, safe={safe}, hidden={hidden}）高度必须是客户区高减 top"
            );
            // 关键不变量：顶边 + 高度 == 客户区高（**相等**，不是 >=）。
            // 写成 >= 会把「越界 top 像素」判成合格，正是上一版的错误。
            let bottom = top + h;
            assert!(
                (bottom - client_h).abs() < 1e-9,
                "（{mode}, safe={safe}, hidden={hidden}）top({top}) + h({h}) = {bottom} \
                 必须等于客户区高 {client_h}：多一分底部被裁掉，少一分底部露白"
            );
        }
        // 边界：客户区比工具栏还矮时归零，不产生负高度
        assert_eq!(content_height(10.0, TOOLBAR_H), 0.0);
        // 收起（top = 0）时铺满整窗
        assert_eq!(content_height(640.0, 0.0), 640.0);
    }

    /// 高度必须**跟着 top 变**：top 有几种取值，高度就有几种。
    ///
    /// 上一版叫 `content_height_is_independent_of_toolbar_mode`，断言的正是反过来的事
    /// （"高度不随模式变"）—— 名字和断言体一起错，所以改名 + 翻转断言。
    #[test]
    fn content_height_tracks_the_toolbar_offset() {
        let client_h = 640.0_f64;
        let rows: Vec<(String, f64, f64)> = [
            ("pinned", false, false),
            ("pinned", false, true),
            ("auto", false, false),
            ("auto", false, true),
            ("auto", true, false),
            ("auto", true, true),
        ]
        .iter()
        .map(|(mode, safe, hidden)| {
            let top = content_offset_for(mode, *safe, *hidden);
            (
                format!("{mode}/safe={safe}/hidden={hidden}"),
                top,
                content_height(client_h, top),
            )
        })
        .collect();
        // top 列至少要有两种取值（否则这个测试退化成恒过了）
        let distinct_tops: std::collections::BTreeSet<String> =
            rows.iter().map(|(_, top, _)| format!("{top}")).collect();
        assert!(
            distinct_tops.len() >= 2,
            "top 应当随模式变化（否则矩阵本身失效），实际只有 {distinct_tops:?}"
        );
        // 每个组合都必须满足不变量，且高度要跟着 top 分档
        let mut heights = std::collections::BTreeSet::new();
        for (label, top, h) in &rows {
            assert!(
                (*top + *h - client_h).abs() < 1e-9,
                "{label}: top {top} + h {h} 必须等于客户区高 {client_h}"
            );
            heights.insert(format!("{h}"));
        }
        assert!(
            heights.len() >= 2,
            "高度应当随 top 变化（收起时铺满整窗、展开时让出工具栏），实际只有 {heights:?}"
        );
    }

    /// pnpm 安装失败时塞进提示里的输出片段：压成单行 + 取末尾 + 超长截断。
    /// 这段文本会直接进 toast / setup 结果行（一行文本），原始输出里的换行会把它
    /// 撑成一屏，把真正的原因挤出视野；完整输出另有 [setup][pnpm] 一行落在 desktop.log。
    #[test]
    fn output_tail_flattens_and_keeps_the_end() {
        assert_eq!(output_tail(""), "");
        // 空白（含换行、缩进）压成单个空格；npm 的报错在末尾，所以保留的是它
        assert_eq!(
            output_tail("  npm error code EACCES \n  npm error path C:\\x \n"),
            "npm error code EACCES npm error path C:\\x"
        );
        // 超长：先压平再取末尾 400 字符，并用省略号标出被截掉的开头
        let long = format!("{}TAIL", "a ".repeat(500));
        let t = output_tail(&long);
        assert!(t.starts_with('…'), "截断时应有省略号标记: {t}");
        assert!(t.ends_with("TAIL"), "末尾（真正的报错）必须保留: {t}");
        assert!(t.chars().count() <= 401, "截断后长度应受控: {}", t.chars().count());
    }

    /// 引导安装 DSH 的参数表：`--prefix` / `--cache` 只能出现在「-g 之后、包名之前」，
    /// 且没设置时必须**一个字都不多**（那就是「用 npm 自己的配置」，不能悄悄变成空值选项）。
    #[test]
    fn dsh_install_args_put_options_between_g_and_package() {
        assert_eq!(
            dsh_install_args("@deepseek-ai/dsh", None, None, None),
            vec!["install", "-g", "@deepseek-ai/dsh"]
        );
        assert_eq!(
            dsh_install_args(
                "@deepseek-ai/dsh@next",
                Some(r"D:\dsh-global"),
                Some(r"D:\npm-cache"),
                None
            ),
            vec![
                "install",
                "-g",
                "--prefix",
                r"D:\dsh-global",
                "--cache",
                r"D:\npm-cache",
                "@deepseek-ai/dsh@next"
            ]
        );
        // 只设置了缓存位置时，参数表里不能冒出 --prefix
        assert_eq!(
            dsh_install_args("@deepseek-ai/dsh", None, Some(r"D:\npm-cache"), None),
            vec!["install", "-g", "--cache", r"D:\npm-cache", "@deepseek-ai/dsh"]
        );
    }

    /// 「换源重试」：`--registry` 只出现在**用户确实填了源**的时候。
    ///
    /// 守两件事：
    ///   ① `registry = None` 时参数表里**一个字都不多** —— 那就是「用 `.npmrc` 里那个源」，
    ///      与加这个功能之前完全一致（默认路径不能因为新功能发生变化）。
    ///   ② 传了源就必须带 `--registry`，且包名仍在最后（与卸载对称）。
    #[test]
    fn dsh_install_args_only_pass_registry_when_given() {
        // ① 没填源：与旧行为逐字相同
        assert_eq!(
            dsh_install_args("@deepseek-ai/dsh@latest", None, None, None),
            vec!["install", "-g", "@deepseek-ai/dsh@latest"]
        );
        // ② 填了源：选项在包名之前，包名压轴
        assert_eq!(
            dsh_install_args(
                "@deepseek-ai/dsh@latest",
                None,
                Some(r"D:\npm-cache"),
                Some("https://registry.npmmirror.com/")
            ),
            vec![
                "install",
                "-g",
                "--cache",
                r"D:\npm-cache",
                "--registry",
                "https://registry.npmmirror.com/",
                "@deepseek-ai/dsh@latest"
            ]
        );
        // ③ 三个选项齐全时顺序固定：prefix → cache → registry → 包名
        let all = dsh_install_args(
            "@deepseek-ai/dsh@next",
            Some(r"D:\dsh-global"),
            Some(r"D:\npm-cache"),
            Some("https://a.example/"),
        );
        assert_eq!(
            all,
            vec![
                "install",
                "-g",
                "--prefix",
                r"D:\dsh-global",
                "--cache",
                r"D:\npm-cache",
                "--registry",
                "https://a.example/",
                "@deepseek-ai/dsh@next"
            ]
        );
        assert_eq!(all.last().map(String::as_str), Some("@deepseek-ai/dsh@next"));
    }

    /// npm 错误码 → 人话：认得出来的要给建议，认不出来的**必须返回空串**。
    ///
    /// 「认不出来就编一个原因」比不提示更糟：用户会照着一条错误的建议去修。
    /// 所以这条测试既钉正向匹配，也钉「未知错误返回空」。
    #[test]
    fn npm_failure_hint_matches_real_error_codes() {
        // 真机原文（2026-10-22 测试机，8 分钟更新失败的结尾）
        let real = "npm http fetch GET 200 https://registry.npmjs.org/openai/-/openai-7.19.0.tgz 166069ms (cache miss)\n\
                    npm error code EIDLETIMEOUT\n\
                    npm error Idle timeout reached for host `registry.npmjs.org:443`\n\
                    npm verbose exit 1";
        let h = npm_failure_hint(real);
        assert!(!h.is_empty(), "真机这条 EIDLETIMEOUT 必须能被认出来");
        // 空闲超时不能退化成通用的「连接超时」文案（两者给的建议不同）
        assert_ne!(h, i18n::t("upd_err_timeout").to_string(), "EIDLETIMEOUT 应命中更具体的那条");

        // 顺序陷阱：EIDLETIMEOUT 里含有 "TIMEOUT"，但必须先匹配空闲超时
        assert_eq!(
            npm_failure_hint("npm error code EIDLETIMEOUT"),
            i18n::t("upd_err_idle_timeout").to_string()
        );
        assert_eq!(
            npm_failure_hint("npm error code ETIMEDOUT"),
            i18n::t("upd_err_timeout").to_string()
        );
        assert_eq!(
            npm_failure_hint("npm error code ENOSPC"),
            i18n::t("upd_err_nospace").to_string()
        );
        assert_eq!(
            npm_failure_hint("npm error code EPERM"),
            i18n::t("upd_err_busy").to_string()
        );
        assert_eq!(
            npm_failure_hint("npm error code EACCES"),
            i18n::t("upd_err_denied").to_string()
        );
        assert_eq!(
            npm_failure_hint("npm error code ENOTFOUND"),
            i18n::t("upd_err_network").to_string()
        );

        // 认不出来 → 空串（调用方据此退回「详见日志」，不编原因）
        assert_eq!(npm_failure_hint(""), "");
        assert_eq!(npm_failure_hint("npm error code EWHATEVER"), "");
        assert_eq!(npm_failure_hint("npm warn cleanup Failed to remove some directories"), "");
    }

    /// 装了要卸得掉：`npm uninstall -g <包名>` 找的是**同一个包名**，所以安装参数表里
    /// 包名必须是最后一个参数，且永远不在选项之前被别的 token 顶掉 —— 参数表一旦被改成
    /// `install -g <pkg> --prefix <目录>` 之类，日志里回显的那行命令复制出来就不是
    /// 「装到所选目录」了（npm 仍接受，但人照着抄会得出错误结论）。
    ///
    /// 这条测试守的是**安装与卸载的对称性**：卸载那一侧没有参数表可拼
    /// （它由 `~/.npmrc` 的 `prefix=` 决定，见 config::apply_npm_prefix），
    /// 所以「装的是哪个包」必须在这里钉死。
    #[test]
    fn dsh_install_args_keep_the_package_name_last_for_symmetry_with_uninstall() {
        let pkg = "@deepseek-ai/dsh";
        for (prefix, cache) in [
            (None, None),
            (Some(r"D:\dsh-global"), None),
            (None, Some(r"D:\npm-cache")),
            (Some(r"D:\dsh-global"), Some(r"D:\npm-cache")),
        ] {
            let args = dsh_install_args(pkg, prefix, cache, None);
            assert_eq!(
                args.last().map(String::as_str),
                Some(pkg),
                "包名必须是最后一个参数：{args:?}"
            );
            // 选项只能出现在 -g 之后、包名之前
            assert_eq!(args.get(1).map(String::as_str), Some("-g"), "{args:?}");
            assert_eq!(args.get(0).map(String::as_str), Some("install"), "{args:?}");
        }
    }

    // ---------- 卸载收尾：只删「真空掉的」目录 ----------

    /// 收尾删除的唯一原语：**只有真空目录才删**，非空一律保留。
    ///
    /// 这条守的是「卸载 DSH 不能顺手删掉别人的东西」：`node_modules` 里完全可能装着
    /// 用户其它的全局包（`@types/*`、`typescript`…），`@deepseek-ai` 下也可能还有别的包。
    #[test]
    fn remove_dir_if_empty_only_removes_truly_empty_dirs() {
        let base = create_private_temp_dir("uninstall-unit").expect("建临时目录");
        // 真空目录 → 删掉（成功时没有「原因」可带，第二个元素是 None）
        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert_eq!(remove_dir_if_empty(&empty), Some(("removed", None)));
        assert!(!empty.exists(), "真空目录应当被删掉");
        // 不相干的目录 → 不报结论（清单里不该出现）
        assert_eq!(remove_dir_if_empty(&base.join("nope")), None);
        // 非空目录 → 保留（里面哪怕只有一个空子目录也算非空）
        let kept = base.join("kept");
        std::fs::create_dir_all(kept.join("child")).unwrap();
        assert_eq!(remove_dir_if_empty(&kept), Some(("kept", None)));
        assert!(kept.exists(), "非空目录必须留下");
        // 文件不是目录 → 不报结论
        let file = base.join("a-file");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(remove_dir_if_empty(&file), None);
        let _ = std::fs::remove_dir_all(&base);
    }

    /// 卸载收尾在两种真实布局下的行为：只回收「DSH 空出来的」那部分。
    ///
    /// 布局一（DSH + 别的全局包共存）：`node_modules` 与 `@deepseek-ai` 都必须留下 ——
    /// 用户机器上其它全局包不能因为卸载 DSH 而消失。这正是真机现场
    /// `D:\Programs\npm\node_modules\@deepseek-ai`（空）与用户其它包共存的判断依据。
    /// 布局二（DSH 是唯一的东西）：两个目录都该被回收，即用户报的「残留空目录」被清掉。
    ///
    /// ⚠ 两个布局的**关键区别是 `@deepseek-ai` 里面有没有东西**，不是 `node_modules` 里
    /// 有没有别的东西 —— 第一版这个测试就写错了：把 `typescript` 建成了 `@deepseek-ai` 的
    /// **兄弟**目录，于是 scope 其实是空的、按设计被回收，断言却要求它保留（CI 实测踩到）。
    #[test]
    fn cleanup_after_uninstall_reclaims_only_what_dsh_left_behind() {
        let base = create_private_temp_dir("uninstall-clean").expect("建临时目录");

        // ---- 布局一：这个 scope 里还有别的包（真机上少见但完全可能）----
        let with_others = base.join("with-others");
        let nm_others = with_others.join("node_modules");
        // 别的作用域包（与 DSH 同级、同样住在 @deepseek-ai 里）
        std::fs::create_dir_all(nm_others.join("@deepseek-ai").join("dsh-plugin")).unwrap();
        // 非作用域包，放在 node_modules 根下
        std::fs::create_dir_all(nm_others.join("typescript")).unwrap();
        std::fs::write(with_others.join("dsh.cmd"), b"leftover").unwrap();
        let items = cleanup_after_uninstall_items(&with_others);
        assert!(
            with_others.join("node_modules").join("@deepseek-ai").is_dir(),
            "scope 目录里还有别的包时，它必须保留（空目录才回收）"
        );
        assert!(
            with_others
                .join("node_modules")
                .join("@deepseek-ai")
                .join("dsh-plugin")
                .is_dir(),
            "别人的包本身一个字节都不能动"
        );
        assert!(nm_others.join("typescript").is_dir(), "别的全局包必须保留");
        assert!(with_others.join("node_modules").is_dir(), "node_modules 必须保留");
        assert!(!with_others.join("dsh.cmd").exists(), "漏下的启动脚本应当被删掉");
        let kinds: Vec<(String, String)> = items
            .iter()
            .map(|i| (i.kind.clone(), i.status.clone()))
            .collect();
        assert!(
            items.iter().any(|i| i.kind == "scope" && i.status == "kept"),
            "被保留的 scope 目录要在清单里如实出现：{kinds:?}"
        );
        // 注意断言的是**状态**、不是「这一项不存在」：node_modules 非空时收尾会如实记一条
        // `kept`（清单必须说清「这个我留下了」），只有 `removed` 才是错的。
        // 第一版写成 `!any(kind == "node_modules")`，把如实报告也判成了失败（CI 实测踩到）。
        assert!(
            !items
                .iter()
                .any(|i| i.kind == "node_modules" && i.status == "removed"),
            "node_modules 非空，绝不能在清单里报成「已回收」：{kinds:?}"
        );

        // ---- 布局二：DSH 是这个作用域里唯一的东西（真机现场的收尾目标）----
        // scope 空掉 → 删掉 scope；node_modules 随之也空了 → 再删 node_modules。
        // 两步是**顺序**的（先 scope 后 node_modules），这也是唯一可能的次序：
        // remove_dir 不递归，node_modules 里还有 scope 在的时候就删不掉它。
        let only_dsh = base.join("only-dsh");
        std::fs::create_dir_all(only_dsh.join("node_modules").join("@deepseek-ai")).unwrap();
        for name in DSH_SHIM_NAMES {
            std::fs::write(only_dsh.join(name), b"script").unwrap();
        }
        let items2 = cleanup_after_uninstall_items(&only_dsh);
        assert!(
            !only_dsh.join("node_modules").exists(),
            "空掉的 node_modules 应当被回收"
        );
        for name in DSH_SHIM_NAMES {
            assert!(!only_dsh.join(name).exists(), "{name} 应当被删掉");
        }
        assert!(
            items2.iter().any(|i| i.kind == "scope" && i.status == "removed"),
            "回收掉的 scope 要在清单里如实出现"
        );
        assert!(
            items2.iter().any(|i| i.kind == "node_modules" && i.status == "removed"),
            "回收结果要在清单里如实出现"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    // ---------- pnpm 定位：两种装法都要认得（2026-10-07 真机现场） ----------

    /// 收尾目录的推导：**必须**认得「DSH 装在 npm 默认全局目录里」这一种落点。
    ///
    /// 2026-10-07 真机现场：`~/.npmrc` 里是 `prefix=D:\Programs\npm`，`dsh.cmd` 也在那里，
    /// 而那**就是** npm 解析出的默认全局目录（向导装完的常态）。旧代码走
    /// `npm_prefix_from_dsh_path`，它有一条「不能等于默认目录」的保守条件 → 返回 None →
    /// 收尾整段被跳过 → 空 `@deepseek-ai` 目录留下，界面报成功。
    ///
    /// 所以这里直接测推导函数本身：给它一个真实的 dsh.cmd，答案必须是它所在的目录，
    /// 哪怕那个目录恰好是 npm 的默认全局目录。
    #[test]
    fn dsh_dir_from_path_works_even_in_the_default_global_dir() {
        // ⚠ 不能建在 %TEMP% 下：`validate_program_file` 会以 err_path_temp 拒绝
        // 「程序路径位于临时目录」（那是防恶意软件落点的安全校验，CI 实测踩到）。
        // 所以这里借用 dsh-home-dir 之外的落点：它是用户数据目录，不受那条规则约束。
        // 测的是**推导逻辑**（能否从 dsh.cmd 得到它所在的目录），与目录本身无关。
        let base = std::env::var("USERPROFILE")
            .ok()
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("dsh-uninstall-test-derive");
        let _ = std::fs::remove_dir_all(&base);
        // 造一个像 npm 全局目录的落点：node_modules + dsh.cmd
        std::fs::create_dir_all(base.join("node_modules").join("@deepseek-ai")).unwrap();
        let dsh = base.join("dsh.cmd");
        std::fs::write(&dsh, b"@echo off").unwrap();

        let cfg = Config {
            dsh_path: dsh.to_string_lossy().to_string(),
            ..Default::default()
        };
        let got = dsh_dir_from_path(&cfg).expect("应当能从 dsh.cmd 推导所在目录");
        assert_eq!(
            got,
            base,
            "推导出的收尾目录必须就是 dsh.cmd 所在的目录"
        );

        // dsh_path 不可用时返回 None（调用方据此「如实报没做」，而不是瞎猜一个目录）
        let bad = Config {
            dsh_path: base.join("nope").join("dsh.cmd").to_string_lossy().to_string(),
            ..Default::default()
        };
        assert!(
            dsh_dir_from_path(&bad).is_none(),
            "dsh.cmd 不存在时不能编一个目录出来"
        );
        let _ = std::fs::remove_dir_all(&base);
    }
    /// pnpm 的落点扫描必须同时认得两种装法。
    ///
    /// 现场（`C:\Program Files\nodejs`）：`where pnpm` 打出来的是**目录**
    /// `…\nodejs\pnpm` 与脚本 `…\nodejs\pnpm\pnpm.CMD`（注意大写 `.CMD`）——
    /// corepack / pnpm 官方独立安装版的 `PNPM_HOME` 布局，脚本在同名**子目录**之下。
    /// 旧代码只认 `<目录>\pnpm.cmd`，于是这个落点被判成「这里没有 pnpm」，
    /// 候选清零 → 界面报「已成功卸载」，而 pnpm 一个字节没动。
    #[test]
    fn pnpm_install_locations_recognizes_both_layouts() {
        let base = create_private_temp_dir("pnpm-layout").expect("建临时目录");

        // ---- 布局 A：npm 全局目录（脚本直接躺在目录根部）----
        let npm_global = base.join("npm-global");
        std::fs::create_dir_all(&npm_global).unwrap();
        std::fs::write(npm_global.join("pnpm.cmd"), b"x").unwrap();
        let locs = pnpm_install_locations(&npm_global);
        assert_eq!(locs.len(), 1, "npm 全局目录应当识别出一个落点：{locs:?}");
        assert_eq!(locs[0].layout, PnpmLayout::NpmGlobal);
        assert_eq!(locs[0].file, "pnpm.cmd");

        // ---- 布局 B：PNPM_HOME 布局（同名子目录 + 大写 .CMD）----
        // ⚠ 断言的是「找到了 pnpm 子目录下的那个脚本」，而**不是** `file` 的字面拼写。
        // Windows 上 NTFS 大小写不敏感：磁盘里真实的 `pnpm.CMD` 用小写去 join 也能命中，
        // 所以 `file` 记下的是**探测顺序里先命中的那个拼写**（CI 实测：期望 pnpm\pnpm.CMD、
        // 实得 pnpm\pnpm.cmd —— 文件是对的，字符串只是探测顺序的产物）。
        // 真正要保证的性质是「file 拼出来的路径确实指向那个脚本」，那才是删除时用的东西。
        let pnpm_home = base.join("nodejs");
        std::fs::create_dir_all(pnpm_home.join("pnpm")).unwrap();
        std::fs::write(pnpm_home.join("pnpm").join("pnpm.CMD"), b"x").unwrap();
        let locs2 = pnpm_install_locations(&pnpm_home);
        assert_eq!(
            locs2.len(),
            1,
            "PNPM_HOME 布局必须被认出来（旧代码只拼 <目录>\\pnpm.cmd，正是这里漏掉）：{locs2:?}"
        );
        assert_eq!(locs2[0].layout, PnpmLayout::Standalone);
        assert!(
            pnpm_home.join(&locs2[0].file).is_file(),
            "file 字段拼出来的路径必须真的指向那个脚本（否则删的是空气）：{}",
            pnpm_home.join(&locs2[0].file).to_string_lossy()
        );
        assert!(
            locs2[0].file.to_lowercase().starts_with("pnpm"),
            "file 必须落在同名子目录（PNPM_HOME 布局），而不是目录根部：{}",
            locs2[0].file
        );

        // ---- 两种布局并存时，两个落点都要在（不能只报第一个）----
        let both = base.join("both");
        std::fs::create_dir_all(both.join("pnpm")).unwrap();
        std::fs::write(both.join("pnpm.cmd"), b"x").unwrap();
        std::fs::write(both.join("pnpm").join("pnpm.exe"), b"x").unwrap();
        let locs3 = pnpm_install_locations(&both);
        assert_eq!(locs3.len(), 2, "两种布局并存时都要认出来：{locs3:?}");
        assert!(locs3
            .iter()
            .any(|l| l.layout == PnpmLayout::NpmGlobal));
        assert!(locs3
            .iter()
            .any(|l| l.layout == PnpmLayout::Standalone));

        // ---- 什么都没有的目录 → 零个落点（这就是「压根没找到 pnpm」那一路）----
        let empty = base.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        assert!(pnpm_install_locations(&empty).is_empty());

        let _ = std::fs::remove_dir_all(&base);
    }

    /// 「pnpm 删掉没有」必须以**整组文件**为准，不能只看 npm 删的那个。
    ///
    /// `npm install -g pnpm` 会写出 `pnpm` / `pnpm.cmd` / `pnpm.ps1` 三个脚本；npm 偶尔
    /// 只删掉其中一个。只检查一个的话就会把「还在」判成「没了」，用户终端里
    /// `where pnpm` 仍然看得见它 —— 那正是「报成功、东西还在」的另一种形态。
    #[test]
    fn pnpm_still_present_checks_every_script_and_the_package() {
        let base = create_private_temp_dir("pnpm-still").expect("建临时目录");
        let dir = base.join("g");
        std::fs::create_dir_all(&dir).unwrap();

        // 一个脚本都没有、包目录也没有 → 确实删干净了
        let clean = PnpmLocation {
            dir: dir.clone(),
            file: "pnpm.cmd".to_string(),
            layout: PnpmLayout::NpmGlobal,
        };
        assert!(
            !pnpm_still_present(&clean),
            "脚本与包目录都不在时才算删干净"
        );

        // npm 漏删了 .ps1（只删了 .cmd）→ 必须仍然判为「还在」
        std::fs::write(dir.join("pnpm.cmd"), b"x").unwrap();
        assert!(pnpm_still_present(&clean), "脚本还在时不能报成功");
        std::fs::remove_file(dir.join("pnpm.cmd")).unwrap();
        std::fs::write(dir.join("pnpm.ps1"), b"x").unwrap();
        assert!(
            pnpm_still_present(&clean),
            "只删掉 pnpm.cmd、pnpm.ps1 还在时也必须判为「还在」"
        );
        std::fs::remove_file(dir.join("pnpm.ps1")).unwrap();

        // 脚本没了但包目录还在（npm 没删干净包）→ 也算「还在」
        std::fs::create_dir_all(dir.join("node_modules").join("pnpm")).unwrap();
        assert!(
            pnpm_still_present(&clean),
            "包目录还在时不能报成功"
        );

        let _ = std::fs::remove_dir_all(&base);
    }

    // ---------- pnpm 卸载之后的全局目录收尾（2026-10-07 顺序缺口） ----------

    /// 卸载 pnpm 之后，`node_modules\pnpm` 空壳与随之空掉的 `node_modules` 必须被回收。
    ///
    /// 真机现场：向导一键安装走 `npm install -g pnpm`，于是 pnpm 就躺在 DSH 那个
    /// npm 全局目录里。卸载顺序是「先 DSH 后 pnpm」，于是：
    ///   1. DSH 那步收尾时 `node_modules` 里**还有 pnpm** → 记一条「已保留」；
    ///   2. pnpm 那步删完包与脚本，却**没有任何收尾** → `node_modules\pnpm` 空壳留着，
    ///      `node_modules` 只剩它因而也删不掉。
    /// 结果 `@deepseek-ai` 干净了、`node_modules` 整个空在那儿。
    #[test]
    fn cleanup_pnpm_global_dir_reclaims_the_empty_shell_and_node_modules() {
        let base = create_private_temp_dir("pnpm-cleanup").expect("建临时目录");
        // 布局：npm 全局目录，node_modules 里只有 pnpm（脚本已被 remove_pnpm_at 删掉）
        let g = base.join("chosen-global");
        std::fs::create_dir_all(g.join("node_modules").join("pnpm")).unwrap();

        let items = cleanup_pnpm_global_dir(&g);
        assert!(
            !g.join("node_modules").exists(),
            "空掉的 node_modules 应当被回收（这正是用户看到的残留）：{items:?}"
        );
        let kinds: Vec<(String, String)> = items
            .iter()
            .map(|i| (i.kind.clone(), i.status.clone()))
            .collect();
        assert!(
            items
                .iter()
                .any(|i| i.kind == "package" && i.status == "removed"),
            "pnpm 空壳目录要在清单里如实出现：{kinds:?}"
        );

        // 幂等：目录已不在时再跑一次，不该报出「已删除」之类的假动作
        let again = cleanup_pnpm_global_dir(&g);
        assert!(
            again.iter().all(|i| i.status != "removed"),
            "目录已经不在了，第二次收尾不该再报「已删除」：{again:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    /// `node_modules` 里还有**别人的包**时，一切照旧保留 —— 收尾绝不能顺手删掉
    /// 用户自己 `npm i -g` 装的东西（这条与 DSH 那条收尾是同一把尺子）。
    #[test]
    fn cleanup_pnpm_global_dir_keeps_other_global_packages() {
        let base = create_private_temp_dir("pnpm-cleanup-others").expect("建临时目录");
        let g = base.join("chosen-global");
        std::fs::create_dir_all(g.join("node_modules").join("typescript")).unwrap();
        // pnpm 的包目录非空（里面还有文件）→ 连它都不能动
        std::fs::create_dir_all(g.join("node_modules").join("pnpm").join("dist")).unwrap();
        std::fs::write(g.join("node_modules").join("pnpm").join("dist").join("a.js"), b"x").unwrap();

        let items = cleanup_pnpm_global_dir(&g);
        assert!(
            g.join("node_modules").join("typescript").is_dir(),
            "别的全局包必须原样保留"
        );
        assert!(
            g.join("node_modules").join("pnpm").is_dir(),
            "非空的 pnpm 目录不能被当空壳删掉"
        );
        assert!(
            g.join("node_modules").is_dir(),
            "node_modules 非空时必须保留"
        );
        assert!(
            !items.iter().any(|i| i.status == "removed"),
            "非空场景下不该有任何「已删除」条目：{items:?}"
        );
        let _ = std::fs::remove_dir_all(&base);
    }

    // ---------- 自选背景音乐：base64 编码与 MIME 推断 ----------

    /// base64 是**手写**的（不想为几十行代码给 Cargo.lock 加一条依赖），
    /// 所以必须钉住它：前端 `atob()` 拿到的字符串错一位，整首歌就解不出来，
    /// 而症状是「选了文件却没声音」，极难联想到编码问题。
    /// 标准向量来自 RFC 4648 的 §10 官方测试值。
    #[test]
    fn base64_matches_rfc4648_test_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foob"), "Zm9vYg==");
        assert_eq!(base64_encode(b"fooba"), "Zm9vYmE=");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    /// 尾部填充只该出现在 1 / 2 字节余数上；长度是 3 的倍数时不能多补一个 `=`
    /// （多一个字符会让前端 atob 之后的字节数对不上，静默截掉一截音频）。
    #[test]
    fn base64_padding_depends_only_on_remainder() {
        assert_eq!(base64_encode(&[1, 2, 3]).len(), 4);
        assert_eq!(base64_encode(&[1, 2, 3, 4]).len(), 8);
        assert_eq!(base64_encode(&[1]).len(), 4);
        assert!(base64_encode(&[1, 2]).ends_with('='));
        assert!(!base64_encode(&[1, 2, 3]).ends_with('='));
    }

    /// 高位字节必须原样编码（音频文件全是二进制，最容易在这里写错）。
    /// 这段数据覆盖 0x00 / 0xFF 与非 ASCII 三类。
    #[test]
    fn base64_handles_high_bytes() {
        assert_eq!(base64_encode(&[0x00]), "AA==");
        assert_eq!(base64_encode(&[0xff]), "/w==");
        assert_eq!(base64_encode(&[0xff, 0xff]), "//8=");
        assert_eq!(base64_encode(&[0xff, 0xff, 0xff]), "////");
        // 0xFB 0xFF 0xBF → +/+/ 附近：验证高次位没有算错（这里最容易出的 bug）
        assert_eq!(base64_encode(&[0xfb, 0xff, 0xbf]), "+/+/");
    }

    /// MIME 只按扩展名给，取不到就回退成 octet-stream ——
    /// 宁可让 WebView2 自己按字节嗅探，也不要猜错类型导致它拒绝加载。
    #[test]
    fn music_mime_covers_the_allowed_extensions() {
        assert_eq!(music_mime("mp3"), "audio/mpeg");
        assert_eq!(music_mime("wav"), "audio/wav");
        assert_eq!(music_mime("m4a"), "audio/mp4");
        assert_eq!(music_mime("ogg"), "audio/ogg");
        assert_eq!(music_mime("flac"), "audio/flac");
        assert_eq!(music_mime(""), "application/octet-stream");
        assert_eq!(music_mime("wma"), "application/octet-stream");
    }

    // ---------- mst pre-boot 注册（register_pending_mst_before_start） ----------
    //
    // 这三条钉的是「一次重启生效」那条链的可测部分。真机那条（装完重启一次工具就
    // 能调用）cargo 测不到 —— 它依赖 DSH 真实 boot 顺序，只能人工验；这里守的是
    // 逻辑前提：常态不花钱、有事真去办、办砸了不拖累启动。

    /// 验收 2：无 pending → 一次注册都不调（日常启动 99% 的路径）。
    /// 用计数器证明「零开销」是真的没调，而不是调了但被忽略。
    #[test]
    fn preboot_mst_skips_without_pending() {
        let mut calls = 0;
        let outcome = preboot_mst(&[], || {
            calls += 1;
            Some("不该跑".to_string())
        });
        assert_eq!(outcome, PrebootOutcome::Skipped, "空列表必须走 Skipped");
        assert_eq!(calls, 0, "空列表时注册闭包一次都不该被调用（零开销）");
    }

    /// 验收 3：有 pending → 真的调了一次注册，并把它的日志行原样带出来。
    /// 两个包都欠着（部分失败的完整形状）也要只跑一次 —— 一次
    /// `activate_pending` 内部就包含逐包补注册，不该按包名循环调用。
    #[test]
    fn preboot_mst_runs_once_and_returns_its_line() {
        for pending in [
            vec!["dsh-tool-search".to_string()],
            vec!["dsh-memory2skill".to_string()],
            vec!["dsh-tool-search".to_string(), "dsh-memory2skill".to_string()],
        ] {
            let mut calls = 0;
            let outcome = preboot_mst(&pending, || {
                calls += 1;
                Some("已补注册".to_string())
            });
            assert_eq!(calls, 1, "{pending:?} 只该调一次 activate_pending");
            assert_eq!(outcome, PrebootOutcome::Ran(Some("已补注册".to_string())));
        }
    }

    /// 验收 4：注册链路 panic → 被捕获成 Panicked，调用方据此只记日志、放行启动。
    /// 这条在 `panic = abort` 的 profile 下会真中止进程 —— 本项目用默认 unwind，
    /// 所以它是有效的（`cargo test` 也会因此只在 unwind 配置下有意义）。
    #[test]
    fn preboot_mst_contains_panic_instead_of_blocking_startup() {
        let payload = std::panic::catch_unwind(|| {
            preboot_mst(&["dsh-tool-search".to_string()], || panic!("模拟注册链路 panic"))
        });
        // preboot_mst 自己把 panic 吃了，所以外层 catch_unwind 应当拿到 Ok
        let outcome = payload.expect("preboot_mst 必须内部捕获 panic，不能让它冒到调用方");
        assert_eq!(outcome, PrebootOutcome::Panicked, "panic 必须变成 Panicked 而不是传播");
    }

    /// 前端读的是 `report.restarted` / `report.blocked_tasks` —— 字段名一改 JS 就静默拿到
    /// undefined（Tauri 的 IPC 不会报错），所以把这个形状挂一条测试。
    #[test]
    fn restart_report_shape_is_stable() {
        let blocked = RestartReport { restarted: false, blocked_tasks: 2 };
        let j = serde_json::to_string(&blocked).unwrap();
        assert!(j.contains(r#""restarted":false"#), "实际: {j}");
        assert!(j.contains(r#""blocked_tasks":2"#), "实际: {j}");
    }

    /// argv 的形状：**第一段是 profile 名**，后面顺序固定。
    /// 这条钉住"换 profile 是替换第一段、不是追加 --profile"——追加会触发 CLI 的
    /// "select a profile only once"，而那是个用户完全看不懂的错误。
    #[test]
    fn launch_args_put_profile_first() {
        assert_eq!(
            launch_args_for("dev", 3080, "").unwrap(),
            vec!["dev", "--port", "3080", "--no-open"]
        );
    }

    /// extra_args 里写 --profile 必须拦下：它会让 DSH 报"重复选择 profile"。
    #[test]
    fn launch_args_reject_profile_in_extra_args() {
        let e = launch_args_for("web", 3080, "--profile x").unwrap_err();
        assert!(e.contains("--profile"), "错误文案应提到 --profile，实际: {e}");
        // `--profile=x` 这种粘连写法同样要拦
        assert!(launch_args_for("web", 3080, "--profile=x").is_err());
    }

    /// 合法 extra_args 追加在固定的前四段之后，顺序不动。
    #[test]
    fn launch_args_append_extra_tokens_after_fixed_prefix() {
        let args = launch_args_for("dev", 1, "--log-level debug").unwrap();
        assert_eq!(&args[..4], &["dev", "--port", "1", "--no-open"]);
        assert_eq!(&args[4..], &["--log-level", "debug"]);
    }

    /// 保留名 / 非法名在构造 argv 这一步就被拒绝，不会 spawn 出一条必败的命令。
    #[test]
    fn launch_args_reject_unusable_profile() {
        for p in ["desktop", "Desktop", "a/b", "", "a b"] {
            assert!(launch_args_for(p, 3080, "").is_err(), "{p:?} 应被拒绝");
        }
    }
}
