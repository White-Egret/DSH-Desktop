# DSH Desktop

Windows 10/11 轻量桌面端（Tauri v2 + Rust + 原生 HTML/CSS/JS），做四件事：启动、配置、运行、更新本机 npm 全局安装的 DSH（DeepSeek Harness）Web 服务。它的第一原则是**不内置任何运行时**——Node 与 DSH 由你自己安装，它只负责把两者接起来（见下面那条加粗的提醒）。英文主文档见 [README.md](README.md)。

> **重要 —— 本程序不内置任何运行时**
>
> - 本程序**不内置 Node.js**。
> - 本程序**不内置 DSH**。
> - 也不下载/部署任何便携版 Node/DSH 运行环境。
> - 用户需主动安装 Node.js 与 DSH（首次运行向导可引导安装，见「环境要求」）。

## 概览

先给一句话概括：把「启动 DSH、看到它的页面」包进一个窗口，其余时间尽量不打扰你。

- **单窗口设计**：顶部 43.2px 工具栏（操作按钮 + 一行状态：状态点 · 端口 · 版本），DSH 就绪后其 Web 界面**直接内嵌在工具栏下方**，绝不打开默认浏览器（启动命令固定带 `--no-open`）。
- 程序按你配置的路径与端口启动 DSH：先 TCP + HTTP 轮询确认服务真正就绪，再加载页面；若 DSH 在就绪前闪退，立即显示最后一条 stderr 报错——就绪就加载，闪退就报错，绝不无限等待。
- **只管理自己启动的进程**：退出时用 `taskkill /PID <pid> /T /F` + Windows Job Object 结束本次启动的 DSH 进程树，绝不使用 `taskkill /IM node.exe /F` 这类误杀式命令——机器上跑着的 node.exe 未必都是它生的。

## 功能特性

清单有点长，先交代读法：**加粗**的条目值得先看；括号里是细节、出处与版本号；装不上、起不来时，直接翻到后面的「故障排查」。

- 端口可配置（默认 **3080**），程序路径（npm / dsh）由环境自动检测、**不设输入框**，安装位置等其它路径在首选项可选
- 端口占用保护：提示而非强杀——可连接现有服务、修改端口、重新检测
- 实际地址识别：DSH 输出中打印了真实监听地址时（如 `dsh web: http://127.0.0.1:3080`），优先按该地址加载
- **next 频道的浏览器会话令牌（token）**：DSH `next`（0.1.2+）用每次进程随机生成的启动令牌保护网页——打印的地址形如 `dsh web: http://127.0.0.1:3080?token=...`，裸地址访问会收到 `401 authentication required`。启动器内嵌页面时保留打印的完整地址（含 `?token=...`）；首次带令牌加载后 DSH 会签发签名 cookie（HttpOnly，默认 30 天），刷新与后续启动不再需要令牌。最近一次加载的页面地址也会被记住（config.json 的 `last_url`，每次使用前校验形状与端口），「连接现有服务」与页面重开同样会带上令牌
- 文件日志：Desktop 日志 `%APPDATA%\com.dsh.desktop\desktop.log`；DSH 输出日志 `%USERPROFILE%\.dsh\logs\dsh.log`；UI 提供「打开日志目录」「复制错误信息」「复制日志」
- 刷新页面：只重载内嵌网页，不重启后台服务 —— 在 DSH 页面内**右键 →「重新加载」**即可，工具栏不再放这颗按钮（`F5` / `Ctrl+R` 快捷键在 Launcher 界面上也仍然有效）
- 一键更新 DSH（npm 全局安装，输出实时可见）：确认弹窗可在 `latest` / `next` 两个频道间任选，升级与退回稳定版同等对待，并提醒先备份 `~/.dsh`
- **安全模式**：用独立纯净家目录（`%USERPROFILE%\.dsh-safe`）在 3081 端口启动 DSH，检查与修复日常环境；只借用 `.credentials.yaml` 一个文件（内容全程不出 Rust 侧），可选「进入时重置基线」把旧安全环境归档而非删除（默认关闭，需要时在首选项开启），退出后自动重启日常实例并验证修复结果 —— 见「安全模式」
- 版本检测同时读取 `latest` 与 `next` 两个 dist-tag（`npm view <包名> dist-tags`），已装版本落后于最新频道时状态栏给出「可更新」标记
- 关闭行为可配：点 X 隐藏到托盘（默认）或退出程序；托盘恢复执行 show + unminimize + set_focus
- **多 Profile**：并排维护几套具名插件组合（`<家目录>\profiles\<名字>`），从托盘子菜单或首选项下拉切换，从内置 web 模板新建，归档用改名完成 —— 见「Profile 管理」
- **能力按需勾选**：新建 profile 只装你在弹窗里勾的那几项（Python 桥接 / Office 桥接 / 记忆，技能与工具，最后一项默认勾选），已有的 profile 之后可用首选项「装能力…」补装 —— 见「预装能力」
- **记忆，技能与工具**：一键装 `dsh-tool-search`（工具按需披露 —— agent 只看得到核心工具加一个 `tool_search`，省 schema token）与 `dsh-memory2skill`（记忆、带实效追踪的经审技能、会话摘要、开场简报）—— 见「记忆，技能与工具」
- 开机自启（官方插件，仅写 HKCU 注册表，无需管理员）；自启时静默托盘化并延迟 15 秒错开冷启动高峰
- 首次运行向导：检测 Node/npm/DSH/pnpm 并引导安装（nodejs.org 官方 LTS 安装包在线下载，或代为执行 `npm install -g @deepseek-ai/dsh`），**可指定 Node / DSH 的安装位置**（如装到 D 盘），Node / npm / DSH 三步全程可跳过；检测到 Node 后还会检查 **pnpm —— 它必须 ≥ 11.26.0**：缺失或版本过低会单独出一步并**拦住「完成」按钮**，装上 / 更新到位才能进入主界面，**一键装完 Node 后也会自动执行 `npm install -g pnpm`**（供之后安装 DSH 插件使用）
- **Node.js 最低版本守卫（24.22.3）**：识别「装了但版本过低」的 Node.js，给出带具体版本号的告警，提供一键升级官方 LTS（沿用同一套校验过的安装流程），同时保留「自行到官网下载」与「保留该版本继续」两条路；点「启动」时用大白话说明原因，而不是让 DSH 带着一段看不懂的错误闪退 —— 见「Node.js 版本检查」
- **安装包完整性校验**：调用 `msiexec` 之前，先把下载的 MSI 与该版本官方 `SHASUMS256.txt` 中记录的 SHA-256 逐字节比对；下载落在一次性随机命名的私有临时目录中，用完即删（原先可预测的 `%TEMP%\node-vX.Y.Z-x64.msi` 路径可能被抢先做成符号链接或被替换）。清单取不到、没有该文件条目、或哈希不一致时**直接中止安装，不提供「仍然安装」选项**，请改用手动下载链接
  - **这条校验的信任根在哪里**（安全审查 M-3）：清单与 MSI 走同一条信道，所以完整性校验实际只归约到传输层。为此钉了两件事：下载地址限定为 `https://nodejs.org/dist/`；调用 curl 时带 `--proto '=https' --proto-redir '=https'`，拒绝 https→http 的降级重定向（curl 默认是允许的 —— 代理只要改掉跳转，后续传输连同清单就可能整段走明文，而且哈希照样自洽）。再往下，信任根是 TLS 加**本机的证书库**：Windows 自带的 `curl.exe` 用 Schannel，会信任企业策略或本地恶意程序塞进系统库的根证书，那种环境下攻击者可以同时替换清单与 MSI。这是**环境性局限，启动器自己关不掉它** —— 真正的解法是随程序固定一份期望哈希，目前没有做。
  - PowerShell 回退路径（`curl.exe` 不可用时）改用 `-EncodedCommand` 传 Base64(UTF-16LE) 脚本，URL / 版本号 / 路径都不会被当成 PowerShell 语法解释；临时目录名改由系统 CSPRNG（`BCryptGenRandom`）生成。
- **中英双语界面**：首选项页可切换「语言 / Language」；工具栏、状态区、弹窗、托盘菜单与启动器日志全部跟随切换，并通过 DSH 的 `cordis.patch.yml`（`locale.preference`；旧版 `settings.yaml` 一并写出）联动 DSH 自身界面语言
- **浅色 / 深色 / 跟随系统外观**：首选项页「外观」三选一；桌面端（工具栏、弹窗、原生标题栏）与内嵌 DSH 页面同步换肤，通过 `cordis.patch.yml` 的 `ui-theme.preference` 联动 —— 旧版 DSH 页面**实时跟随、无需重启**，新版 DSH 在其下次启动后生效
- **窗口布局记忆**：记住主窗口的大小 / 位置 / 最大化状态（官方 `tauri-plugin-window-state`），下次启动原样恢复；显示器拔插后由插件校验坐标，不会出现「窗口飞到屏幕外」—— 见「窗口布局记忆」
- **工具栏显示模式（固定 / 自动隐藏）**：首选项里二选一——常驻，或默认收起在窗口顶部、鼠标移到窗口最上沿 8px 时滑出、离开工具栏半秒后收回（自动模式下内容区占满整窗，工具栏悬浮其上）；`Ctrl+Shift+H` 快速切换。**安全模式强制固定显示** —— 见「工具栏显示模式」
- 单实例锁：重复双击只聚焦已有窗口

## 环境要求（Requirements）

| 项目 | 要求 |
|---|---|
| 操作系统 | Windows 10 或 11，x64 |
| WebView2 | Win10/11 一般已随 Edge 预装；安装包缺失时可引导安装 |
| Node.js | **24.22.3 或更高**（DSH 的运行下限）。**不随本程序分发** |
| pnpm | **11.26.0 或更高**（本程序的硬要求）：向导检测到 Node 后一并检查，缺失**或过低**都会单独出一步并**拦住「完成」**，装上 / 更新到位才能进入（自动安装 Node 后也会自动装上） |
| DSH | 通过 npm 全局安装。**不随本程序分发** |

> 组件次序（Node.js / npm / pnpm 在前、DSH 在后）与首次运行向导一致 —— DSH 是**靠 npm 装出来**的那一个，所以排在最后。

## 环境准备（Prerequisites）

启动服务前必须具备以下三项（首次运行向导就按这个次序逐项检查 —— **pnpm 必须 ≥ 11.26.0**，DSH 排最后）：

1. **Node.js（含 npm）**——从官网 <https://nodejs.org/en/download> 安装 LTS 版，**要求 24.22.3 及以上**（见「Node.js 版本检查」一节）；
2. **pnpm（要求 11.26.0 及以上）**——之后安装 DSH 插件时用它：

   ```bash
   npm install -g pnpm
   ```

   首次运行向导会在检测到 Node 后一并检查 pnpm：**缺失或低于 11.26.0** 时单独出一步「缺少 pnpm / pnpm 版本过低」，可一键安装或更新，并且**在 pnpm 达到下限之前一直拦着「完成」按钮**（本程序要求 pnpm ≥ 11.26.0 —— DSH 靠它安装插件）；选择让程序自动安装 Node 时，装完 Node 会**自动**执行上面这条命令。

3. **DSH**——全局安装：

   ```bash
   npm install -g @deepseek-ai/dsh
   ```

可用以下命令自检：

```bash
node --version
npm --version
dsh --version
```

缺什么时程序会给出明确错误（哪个组件没找到、找过哪些位置、怎么修），不会无限等待。首次运行向导也会自动检测：缺 Node 时提供一键下载运行 nodejs.org 官方 LTS 安装包（运行时在线下载，绝不内置），缺 DSH 时可代为执行 `npm install -g @deepseek-ai/dsh`。**检测到 Node 之后还会检查 pnpm**（之后安装 DSH 插件要用的包管理器）：缺失或低于 11.26.0 时向导给出「缺少 pnpm / pnpm 版本过低」一步，可一键安装或更新；而**选择让程序自动安装 Node 的话，装完 Node 会紧接着自动执行 `npm install -g pnpm`**，无需再点一次。pnpm 有**硬下限 11.26.0**：在它缺失或低于下限期间，向导的「完成」按钮保持禁用（其余各步仍可跳过：稍后手动安装），失败原因（无网络/下载失败/权限不足/用户取消）都会明确提示。

### 引导安装 Node.js 的安装位置

「缺少 Node.js」这一步里有一个**安装位置**输入框，**默认已按本机官方默认路径填好**（`%ProgramFiles%\nodejs`，通常就是 `C:\Program Files\nodejs`；Windows 装在 D 盘时它也在 D 盘 —— 这个值由后端按环境变量算，不是前端写死的字符串）。要装到别的盘，把值改成 `D:\nodejs` 之类即可，也可以点「浏览」选文件夹；清空则回到官方默认目录。它最终以 `INSTALLDIR=<路径>` 交给官方 MSI —— 官方安装包的目录页正好绑在这个公开属性上（本机缓存 MSI 的 Property 表实测 `WIXUI_INSTALLDIR = INSTALLDIR`），而程序走的是 `/passive`，那个页面不会被画出来，所以路径只能在这里问。

几条要注意的：

- **用户改过的值不会被覆盖**：安装位置预填的是默认路径，但你一旦手动改过（或「浏览」选过），之后点「重新检测」也不会把默认值写回去。

- **仍然是整机安装**：官方 MSI 是 `ALLUSERS=1`，装到 D 盘一样要过 UAC —— 权限这件事不因换盘而改变。
- **只对「首次安装」生效**：「Node 版本过低 → 一键升级」那条路**不开放**换目录 —— 同一个 ProductCode 在升级时改 `INSTALLDIR` 会留下旧目录与旧的 PATH 条目。真要换盘，先卸载 Node.js 再重装。
- **装完会核对**：MSI 对拼错/不认识的属性是**静默忽略**的（照样返回 0），所以安装后程序会确认 `node.exe` 真的落在指定目录里；没落进去就如实报错，而不是弹一个「安装成功」骗人。
- **路径会被校验**：绝对路径、无 `..`、盘符必须存在、不含 `< > " | ? *`、不落进 `Windows` / `ProgramData`、不直接装到 `Program Files` 根目录、长度上限 200 字符。不合法会当场拒绝，而且**不会先下载那 30MB**。

### 引导安装 DSH 的安装位置

「缺少 DSH」这一步同样有一个**安装位置**输入框，默认已填好 **npm 的全局目录**（程序问一次 `npm config get prefix`，问不到才回落 `%APPDATA%\npm`；通常就是 `C:\Users\<用户名>\AppData\Roaming\npm`，也就是 DSH 现在这个位置）。想装到别的盘，改成 `D:\dsh` 之类即可，也可以点「浏览」选文件夹；清空则回到 npm 自己的默认目录。

它最终以 `--prefix <目录>` 交给 npm，**并且会在这个目录里跑 npm 之前，先把它写进 npm 自己的用户级配置**（`~/.npmrc` 的 `prefix=` 一行）。后半句才是「卸载不用加任何参数」的原因：`--prefix` 只管那一条命令，npm 自己解析出的全局目录仍然是默认那个，而 DSH 实际躺在别处 —— 于是裸 `npm uninstall -g @deepseek-ai/dsh` 会去默认目录里找、什么也没找到、平静地报一句「up to date」，把 `dsh` / `dsh.cmd` / `dsh.ps1` 与 `node_modules\@deepseek-ai\dsh` 全留在原地。写进 `prefix=` 之后，npm 自己的答案与 DSH 实际所在的目录就是同一个，一条 `npm uninstall -g @deepseek-ai/dsh` 就能删干净。这一行用的是与「npm 缓存位置」同一套最小行编辑（注释、token、其它键逐字保留，只动 `prefix` 这一行）；本次安装的子进程环境里还会额外钉住 `npm_config_prefix`，让项目级 `.npmrc` 无法把这次安装悄悄引到别处。

**注意这不是 Node 那种整机安装**：不需要管理员权限（目录是当前用户可写的就行）。代价是「npm 全局目录」本来就是所有全局包共用的 —— 一旦把它指到 `D:\dsh`，以后你在终端里 `npm install -g <别的包>` 也会装到那里（这是 npm 自己「只有一个全局目录」的模型，不是本程序额外加的限制）。

几条要注意的：

- **装完会把该目录写进你的用户 PATH**（`HKCU\Environment` 的 `Path`，保持 `REG_EXPAND_SZ`，不碰系统 PATH、不需要管理员）：这样终端里也能直接敲 `dsh`，本程序以后也检测得到它。当默认位置本来就在 PATH 里时什么都不改。写不进去（极少见，例如注册表被策略锁定）会如实提示，而不是假装成功 —— 程序自己用完整路径启动 DSH，不受影响。
- **装完会核对落点**：npm 的退出码 0 只代表它自己认为成功，所以安装后程序确认 `dsh.cmd` 真的在指定目录里；没落进去就报错，并附上实际检测到的位置。程序还会问一次 npm「你现在解析到的全局目录是哪个」，若与所选目录不一致（`npm_config_prefix` 环境变量、项目级 `.npmrc` 压过了它）就当场说明 —— 那正是「以后裸 `npm uninstall -g` 会去错的地方找」的情形。
- **更新装回原地**：「更新 DSH」不再固定装到默认目录，而是按 `dsh.cmd` **实际所在**的目录加 `--prefix` 更新 —— 否则机器上会留下第二份 DSH，检测到哪一份变成看运气。**同一次更新还会把该目录补写进 `~/.npmrc`**：旧版本装好的机器（配置里什么都没留下的那些）就是靠这一步被治好的。
- **用户改过的值不会被覆盖**：与 Node 那条一致，一旦手动改过（或「浏览」选过），点「重新检测」不会把默认值写回去。
- **路径会被校验**：绝对路径、无 `..`、盘符必须存在、不含 `< > " | ? *`、不落进 `Windows` / `ProgramData`、不直接装到 `Program Files` 根目录、长度上限 200 字符；**不能含 `%` `!`** —— 这个值要经 `cmd.exe` 交给 `npm.cmd`，而 cmd 在双引号内仍会展开 `%VAR%`、开启延迟展开时 `!` 另有含义，无法可靠转义，只能拒绝；**也不能含 `#` `;`** —— 它现在还会写进 `~/.npmrc`，而 npm 的 ini 解析器把这两个字符当注释起点，路径会被**静默截断成另一个目录**。
- **目录会被自动创建**：npm 对不存在的 `--prefix` 会直接以 `ENOENT … lstat` 失败（它不像 MSI 那样替你创建 prefix），所以程序先建目录，建不了就明确报错。

## Node.js 版本检查

DSH 的运行下限是 **Node.js 24.22.3**（`@deepseek-ai/dsh` 0.3.x 的 `engines.node` 为 `^24.22.3 || >=26.13.1`）。而**旧版已发布的 `@deepseek-ai/dsh` 包并不声明 engines**，所以在旧版 Node 上 npm 照装不误，问题只在运行时暴露（例如 Node 21.7.3 上 DSH 根本起不来）。

本程序因此把检测到的 `node --version` 与这条下限比较，把「看不懂的启动失败」变成一道可决策的提示。**Node 的版本与安装决定统一收在首次运行向导里**——首选项里没有 Node 一行，之后要升级就直接用官方安装包：

| 位置 | 行为 |
|---|---|
| 首次运行向导 | Node.js 一行显示 **⚠ 版本过低** 与 `21.7.3 → v24.22.3+`，并给出告警面板：**一键下载并安装最新 LTS**（与「缺少 Node」同一套 SHA-256 校验过的官方 MSI 流程）、**自行到官网下载安装**、**重新检测**、**保留该版本，仍要继续**。向导只在首次运行时出现（`config.json` 一存在就不再出现），所以这是做这类决定的地方。 |
| 点「启动」 | 直接拒绝并把原因说清楚（「检测到 21.7.3，DSH 要求 v24.22.3 或更高」），并指到官方 LTS 安装包，不再让 DSH 闪退后甩一段看不懂的错误。 |

- **「保留该版本，仍要继续」** 写入 `config.json` 的 `node_min_ack`（只动这一个键，读取-修改-写回，不重写你的其它设置），并关闭启动拦截。它记录的是**你当时接受的那条下限**：程序以后提高要求会重新提示，而不是永久关掉。这是向导里的一次性决定，界面里没有再打开/关闭它的开关。
- **版本号绝不猜。** 没装 Node、`node --version` 读不到、版本串解析不了，一律记为 `? 无法判定`——会提示，但**不会**拦截启动：读不出版本号不等于运行时坏了。
- **升级不会连累 DSH。** 官方 MSI 会覆盖原目录里的 Node.js（PATH 不变），DSH 的全局命令在用户 npm 目录，因此引导升级不需要重装 DSH。若安装程序退出后版本号看起来还没变，重启本程序（PATH 可能需重启才刷新）后再点「重新检测」。

## 安装（Installation）

如果不想从源码安装，可以直接从以下链接下载现成的 **Windows 10/11 安装包**（DSH-Desktop-windows-nsis.zip）：

- <https://github.com/White-Egret/DSH-Desktop/releases>

或

- <https://tfevx3uq.qwenwork.host/DSH-Desktop-windows-nsis>

无需本地 Rust 环境——GitHub Actions 云端构建（见下一节）。取最新成功构建的产物：

- `DSH-Desktop-windows-nsis` → 内含 `DSH Desktop_<版本>_x64-setup.exe`（NSIS 安装包，推荐）
- `DSH-Desktop-windows-msi` → MSI 安装包
- `DSH-Desktop-windows-portable-exe` → 免安装独立 exe

用 NSIS 安装包安装或直接运行便携 exe。首次启动会出现一次环境检查向导；一旦 `%APPDATA%\com.dsh.desktop\config.json` 存在即不再出现。

**下载后请校验。** 每次构建都会产出一份 `SHA256SUMS.txt` —— 维护者把它放进 Release 时它就随 Release 一起 —— **以及**针对该次运行全部产物记录的一份签名「构建来源证明」。两者都出自**构建流程本身**，而不是把文件交给你的人；这正是关键：文件可以从任何渠道拿到，但校验要拿文件所在主机**控制不了**的源来比对。同一份校验值也会打印在每次构建日志末尾（「生成 SHA-256 校验清单」那一步），什么都不用下载就能直接读到。

```powershell
# 1) 哈希校验：与该文件在 SHA256SUMS.txt 中对应的一行比对（不区分大小写）
Get-FileHash .\DSH-Desktop-windows-nsis.zip -Algorithm SHA256

# 2) 更强的一道：证明这个二进制确实出自本仓库的 build-windows.yml
#    （需 GitHub CLI；对解压出来的 .exe 执行）
gh attestation verify ".\DSH Desktop_<版本号>_x64-setup.exe" --repo White-Egret/DSH-Desktop   # 去掉尖括号
```

第 2 项是由 Sigstore 签名的声明，把文件的哈希与本仓库、本 workflow 文件、以及构建它的那个具体 commit 绑在一起，因此**不需要事先信任任何我们贴出来的字符串**。它作用于安装包/便携 exe 本身（`gh` 校验的是文件而不是压缩包，先解压），并且存放在那次 workflow 运行里、而不是 Release 页面上。

上面两道校验对从镜像下载的文件同样有效，而这正是那个镜像可以继续放心用的原因：它存的是同一批构建产物的**逐字节相同**的副本。`gh` 是按文件的摘要去查证 attestation 的，因此不关心你从哪里拿到文件 —— 反过来，向镜像索取它**自己**的校验值则毫无意义：被换掉的文件和被换掉的校验值会一起送过来。

> 这些产物**没有代码签名**，所以首次运行时 Windows SmartScreen 会提示"未知发布者"（部分受管企业电脑甚至会直接拒绝运行未签名的可执行文件）。为什么这不是"买张证书"就能解决：代码签名证明的是**谁发布的**这个文件，而哈希证明不了这一点；EV 证书自 2024 年起**不再**免检直达，也就是说所有方案（包括付费的）都要从零信誉开始、靠一次次发布累积；而最便宜的托管签名服务（Azure Artifact Signing，约 $9.99/月）对个人开发者只开放美国与加拿大。对这类项目而言免费的路子是 [SignPath Foundation](https://signpath.io)（为符合条件的开源项目提供代码签名），目前正在评估。在那之前，上面这两道校验才是你确认"文件就是本仓库构建出来的那一个"的依据。

**默认安装到哪里。** NSIS 安装包的默认目录是 **`C:\Users\<用户名>\DSH Desktop`**（当前用户安装，不需要管理员权限），安装时的「选择安装位置」页仍可改成任意目录。**升级安装沿用原路径**：安装程序会从注册表读取上次的安装位置并继续用它，因此不会在新默认目录下多出一份。MSI 是另一套「整机安装」包，默认目录仍是 `C:\Program Files\DSH Desktop`。

> 这个默认值来自一份「随仓库保存」的 Tauri NSIS 模板（`src-tauri/nsis/installer.nsi`，通过 `bundle.windows.nsis.template` 接入）：Tauri 没有「默认安装目录」配置项（[tauri-apps/tauri#11015](https://github.com/tauri-apps/tauri/issues/11015)），而 NSIS 是在 `.onInit` 里定死这个值的，安装钩子（installer_hooks）执行得太晚、改不到默认值。该文件是**脚本生成、不要手改**：`node scripts/gen-nsis-template.mjs` 会按 `package-lock.json` 里**锁定的** `@tauri-apps/cli` 版本取对应官方模板，只打这一个补丁；升级 CLI 后重跑一次，模板就不会与 bundler 悄悄脱节。

## 从源码构建（Build from source）

需要：Node.js 18+/20 LTS、Rust stable（MSVC）、Visual Studio Build Tools、WebView2。

```bash
npm ci
npm run tauri build
```

产物位于 `src-tauri/target/release/bundle/nsis/`、`.../msi/`，独立 exe 在 `src-tauri/target/release/`。

### 不需要 Rust 工具链的本地检查

两个只用 Node 的脚本，专门拦「本来要等 CI 才发现」的那类错误（它们只读文件、并在一个桩 DOM 里跑前端；不编译、不联网）：

```bash
npm run check:i18n-args    # 所有 i18n::fmt / i18n::t 的参数必须是 `&&…` 形态（E0277 护栏）
npm run verify:uninstall   # 端到端：写 prefix → 安装 → 裸卸载 → 收尾，全程在临时目录里
```

`check:i18n-args` **先跑自测**（故意写错的样本必须被报出来），所以它「没有输出」不会是假绿；`verify:uninstall` 会造一个一次性 HOME 与本地 tarball 包，绝不碰你真实的 `~/.npmrc`。两者都**不进 CI**：它们的作用是让本地迭代更便宜。

> NSIS 安装包的默认安装目录由 `src-tauri/nsis/installer.nsi` 决定（见「安装」一节）。升级 `@tauri-apps/cli` 后请执行 `node scripts/gen-nsis-template.mjs` 重新生成并提交。

## GitHub Actions 构建

`.github/workflows/build-windows.yml` 在 push 到 `main`/`master`、打 `v*` 标签、PR 时自动构建，产物见「安装」一节。先说句泄气的话：首次构建约 8~15 分钟（Rust 编译快不起来），之后有缓存会快很多。

**手动触发只跑测试。** 手动运行这个 workflow（Actions → Build Windows → Run workflow）时只执行 `cargo test --lib` 那个 job：几十秒出结果，不打包、不上传产物 —— 这是改 Rust 代码时的快速通道；打包 job 在手动触发时被跳过（`if: github.event_name != 'workflow_dispatch'`）。

## 使用（Usage）

1. 安装/运行 **DSH Desktop**，窗口默认 1376×774。
2. 首次启动出现环境检查向导：
   - 已装齐 → 点「完成，进入主界面」；
   - Node / npm / DSH 有缺失 → 用引导按钮安装，或直接跳过进入主界面（之后启动会给出明确错误）；**pnpm 不在此列** —— 缺失或过低跳不过去（见下一条）；
   - Node 已就绪而 **pnpm 缺失或低于 11.26.0** → 多出「缺少 pnpm / pnpm 版本过低」一步，可一键安装或更新；**pnpm 达到 v11.26.0 之前「完成」按钮一直不可点**（本程序要求它 ≥ 11.26.0，DSH 靠它装插件）。
3. 点 **▶ 启动**（或让程序自动拉起）：状态区显示等待秒数，就绪后无缝切换为内嵌的 DSH 页面。
4. 工具栏右侧始终显示：状态点 · 当前端口 · 版本（有新版本时附带「可更新」标记）。版本在每次程序启动 / DSH 服务启动或重启时自动检测（本地 `dsh --version` + 远端 `npm view <包名> dist-tags`，一次拿到 latest 与 next 两个频道），无需手动点击。详见「版本频道检测」。
5. 默认点 X 是隐藏到托盘（可在首选项改为退出）；从托盘图标/菜单唤回窗口；托盘菜单「退出」才真正结束本程序及其启动的 DSH 进程树。

程序实际执行的命令示例（以你的配置为准）：

```text
默认访问地址:        http://127.0.0.1:3080
DSH 启动命令示例:     dsh web --port 3080
全局安装命令示例:     npm install -g @deepseek-ai/dsh
pnpm 安装命令示例:     npm install -g pnpm
```

## 配置（Configuration）

配置文件：`%APPDATA%\com.dsh.desktop\config.json`（当前用户目录，绝不写入 Program Files 或程序安装目录）。

工具栏打开 **⚙ 首选项**。程序真正要执行的两个路径（`npm.cmd`、`dsh.cmd`）**刻意不设输入框**：留空或失效时由 `where` 查找与常见目录扫描（如 `%ProgramFiles%\nodejs`、`%APPDATA%\npm`）自动补全，且每次加载 / 保存都会按本机环境补一次 —— 手改坏的值能自愈，而不会变成一个永远点不动的按钮。其余字段在保存时校验。

| 配置项 | 默认值 | 说明 |
|---|---|---|
| DSH 家目录 | `%USERPROFILE%\.dsh` | 经 `DSH_HOME` 传给 DSH；进程工作目录取其上一级；不是工作区 |
| 用户环境变量 `DSH_HOME` | 自动（无开关） | **自动规则**：家目录非默认时，保存后写进当前用户的 `HKCU\Environment`，让**你另外打开的终端**里的 `dsh` 也用同一个家目录；改回默认值则自动删除；本程序自己（含安全模式）始终显式注入，不受此项影响；见下方「写入用户环境变量 DSH_HOME」 |
| 端口 | `3080` | 必须为 1~65535，保存时校验，下次启动生效 |
| 就绪超时 | `360` 秒 | 冷启动可能较慢；**0 = 一直等待** |
| 点击窗口 X 时 | 隐藏到托盘 | 可改「退出程序」（结束本次启动的 DSH 进程） |
| 附加参数 | 空 | 追加在 `dsh web --port N --no-open` 之后；只接受普通参数（见下） |
| 包名 | `@deepseek-ai/dsh` | 用于 `npm view <包名> dist-tags` 版本查询，并据此拼装更新命令 |
| 开机自动启动 | 关 | 即时生效，写 HKCU\...\Run，无需管理员 |
| npm 缓存位置 | 空（不动 npm 配置） | 写进 npm 自己的 `~/.npmrc`（`cache=` 一行），所以终端里的 npm 也跟着用；见下方「npm 缓存位置」 |
| 包源 registry | 只读提示，**点按钮才改** | 状态行比对 npm 与 pnpm 在 DSH 工作目录下各自生效的源，不同才亮按钮；只动 pnpm、不碰 npm 的配置；见下方「包源 registry 对齐」 |
| Python 环境 | 默认不装 | 状态行 + **基本安装 / 数据分析扩展包** 两颗按钮，外加一行把装好的库挂成 AI 工具的能力桥接；见下方「Python 环境」 |
| 界面语言 | `zh`（中文） | `zh` / `en` 可选；见下方「界面语言」 |
| 外观 | `system`（跟随系统） | `light` / `dark` / `system` 可选；见下方「外观」；老配置首次加载时自动继承 DSH 现有主题 |
| 启动音乐 | 开，音量 60，用内置曲 | 开关 / 音量 / 自选音乐文件三项一组；见下方「启动等待页的背景音乐」 |

> 「更新参数」这一配置项已取消：更新命令固定为 `npm install -g <包名>@<频道>`（若 DSH 装在自定义目录，会按 `dsh.cmd` 实际所在目录补一个 `--prefix`，见「引导安装 DSH 的安装位置」），频道（`latest` / `next`）在点「⤓ 更新 DSH」时当场选择，见「更新 DSH」一节。需要定制 registry / 代理等 npm 行为，写在**用户级** `~/.npmrc`（`C:\Users\<用户>\.npmrc`）即可 —— 全局生效、且不会在 DSH 目录树里添文件（本机即如此配置）；写在 DSH 家目录**上一级**的 `.npmrc` 也行（npm 的工作目录就是那里），但那会让该目录多出一个文件。注意 **pnpm 不读 `~/.npmrc`**：它自己的全局源在 `pnpm config set registry` 写出的 `auth.ini` 里 —— 「安装/卸载」弹窗「包源 registry」那颗按钮处理的正是它。

### 搬家：改家目录前必读（profiles\node_modules 不能拷）

首选项里「DSH 家目录」那一格在被改动时（手输或点「浏览」），下方会亮出一条琥珀色警告；点「保存」时还会再问一次。原因是**家目录里的 `profiles\node_modules` 不能按普通目录拷贝**：

- 它不是真实文件，而是几百个**指回安装目录的 Windows 目录联接（junction）**。DSH 每次启动都要校验这层「安装回退」，发现 `@deepseek-ai\dsh` 是个真实目录、又不受 DSH 托管，就直接抛错退出 —— **整个服务起不来**（本机实测：Node 退出码 1、端口从未就绪）。
- 常规拷贝工具（资源管理器拖拽、`xcopy`、**不带 `/SL` 的 `robocopy`**）不保留这些链接，会把它们**展平成一堆空目录** —— 拷过去的是一份看起来齐全、实际必然启动失败的树。
- **正确做法**：把旧家目录的内容拷到新位置之后，**把 `<新家目录>\profiles\node_modules` 整个删掉**，让 DSH 下次启动时自己重建（重建结果与原状一致：junction 指回安装目录）。其它内容（会话、技能、配置、凭据、插件快照、日志）照拷不误。
- 确实要整树原样拷贝，就用 `robocopy <旧> <新> /E /SL`（`/SL` = 复制符号链接本身而不是它的内容）。
- **如果只是想重建一个新的家目录**，那就不必拷贝旧家目录的全部内容 —— 只需拷贝 `.credentials.yaml`（或再加上 `$DSH_HOME/profiles/web/cordis.patch.yml`）就可以了，其余的 DSH 会在重启的时候自动生成。
- **先备份**：搬完之后建议把旧家目录留几天，确认日常模式一切正常再归档。


### 记忆，技能与工具

「安装/卸载」弹窗里的第一块（**记忆，技能与工具** / *Memory, skills & tools*）一键装两个插件：**`dsh-tool-search`** 与 **`dsh-memory2skill`**。两个成品 tgz 都随程序分发，不联网取包。

它取代了更早的「记忆，技能与知识库」块（那一版装的是 `dsh-kb`）。`dsh-kb` 不再随程序分发 —— 如果你是从有它的版本升上来的，现在这一块装的是两个不同的插件。不点按钮就什么都不会装。

#### 它带来什么

- **工具按需披露（`dsh-tool-search`）**：每个 agent 起始只看得见核心工具加一个 `tool_search`，profile 注册的其余工具都通过逐 agent 的 restriction 先藏起来；模型调一次 `tool_search("<关键词>")` 拿回命中工具的完整定义，下一步这些工具就对它可见。省的是**每次请求的 tool schema token** —— 装了几十个插件的 profile 不必每轮都把这些 schema 全付一遍。
- **记忆与技能（`dsh-memory2skill`）**：agent 能记录经验与纠正，重复出现的可以起草成经人确认的 `SKILL.md`。技能带**实效追踪** —— 每个技能在 completed 与 failed 回合里各被加载了几次 —— 只有累计到足够的成功使用才被标为 *trusted*。失败只计数、**永不**自动降级，而是由状态行给出「建议复核」。**事件层**记录决策、修复、坑与纠正，带 `supersedes` / `closes` 关系，并有 `global` 作用域存放跨工作区通用的经验。会话结束时会**确定性起草摘要**；长会话由同工作区的下一个会话接手。新会话会收到**开场简报**（最近工作、最近事件、待补账提醒）。记忆按会话自己的工作目录归档，两个工作区互不可见；老版本写在进程级位置的数据原样保留、仍可检索。

> **`tool_search` 是 token 优化，不是安全边界。** 工具「藏着」只意味着它的 schema 不在模型的上下文里；DSH 里任何插件或脚本仍然够得着所有已注册的工具。别指望靠工具披露把什么东西挡在门外。

插件注册后会有两个配套技能：`memory2skill-digest`（把一个结束的会话消化成确认过的摘要加事件）与 `memory2skill`（复核累积的纠正、判断是否值得沉淀成技能）。

**装完之后要重启 DSH**，插件才会加载。状态行分别报告「两个包是否已在 profile 里」与「正在跑的 DSH 有没有真的加载它们」这两件事。如果某个 profile 从来没拿到它们，见「Profile 管理」—— 能力是按需勾选的，一个从没要求过这一块的 profile 会如实说「已安装，但当前 Profile 没有注册」。

### Python 环境

生成 Office 文档（`.docx` / `.pptx` / `.xlsx`）与做数据分析都要用到 Python，所以「安装/卸载」弹窗里给了一个 **Python 环境**块：

- **状态行** —— 本机有没有可用的 Python（≥ 3.10）、版本与路径，以及两组推荐包装没装。判断用 `importlib.util.find_spec` 真去 import 而不是看 `pip list`：装了但用不了的算没装；Python 2 与 Microsoft Store 那个「点了去应用商店」的 `python.exe` 执行别名都算没有。
- **基本安装** —— 本机已有可用解释器就**跳过本体**；否则从 python.org 下载最新稳定版 CPython（版本解析自下载页，失败时回落到内置的固定版本），**先从该版本的官方发布页取 SHA-256 校验通过才执行**（拿不到哈希就不装，与 Node.js 那条路同一条纪律），然后用 `/passive InstallAllUsers=0 PrependPath=1 Include_test=0` 跑官方安装程序 —— 装给当前用户、不弹 UAC、自写 PATH、自带进度窗口，最后执行 `pip install markitdown pdfminer-six pdfplumber mammoth olefile python-docx python-pptx openpyxl XlsxWriter lxml Pillow et_xmlfile dsh-python-bridge`。
- **数据分析扩展包** —— 在基本包装完之后再加 `numpy pandas python-dateutil tzdata`。
- **装好之后这两颗按钮会变成「卸载…」** —— 同一颗按钮，按当前状态在「装」与「卸」之间切换。卸载是破坏性操作，所以**都要先过一道确认框**，框里列出将执行的命令、以及**不会被删掉**的东西。
  - **卸载办公包** = 摘掉 AI 能力桥接插件（`dsh plugin --profile <profile> remove @local/dsh-desktop-python-bridge`）+ 删掉释放出来的桥接代码 + 卸掉上表那 13 个包。摘插件走 `dsh plugin` 而不是手删 profile 里的 `node_modules` —— 后者会留下「清单里还挂着、文件已没了」的幽灵条目，DSH 每次启动都去解析一个不存在的包。
  - **卸载数据分析扩展包** = 只卸那 4 个包，**不动桥接与它的 12 个工具**。数据分析能力正是 `execute_python_sandbox` 这条沙箱路径提供的，卸掉桥接会让它变成没人用的孤儿。
  - **Python 本体一律不卸** —— 那交给系统自己的软件管理机制。
  - 卸办公包时若扩展包还装着，会多问一句：先卸扩展包更干净（免得 numpy / pandas 留在机器上没人用），但**直接只卸办公包也完全可行** —— 沙箱里跑 pandas 仍然可用。
- **安装位置** —— 只在还没装 Python 本体时出现。留空 = Python 官方默认；填上（或点「浏览」）可装到如 `D:\Python314`。它以 `TargetDir=…` 交给官方安装程序，**装完核对落点**：安装器报成功却没把 `python.exe` 放进指定目录的，会如实报错而不是报成功。`Program Files` **连同其子目录会被当场拒绝** —— 本程序是「装给当前用户、不弹 UAC」的，那个权限本来就写不进去；与其等到下载与哈希校验全过之后才抛一句「退出码 5」，不如现在就把规则说清楚。

面板里实时显示进度（下载百分比、安装程序退出、`pip` 的逐行输出），与首次运行向导共用同一把「同一时刻只跑一个」的锁，每一步都会写进 `desktop.log`。

#### Python 版本下限为什么是 3.10 而不是 3.8

基本安装清单里有两个包硬性要求 **≥ 3.10**：`markitdown`（PyPI 0.1.8，`Requires-Python >=3.10,<3.15`）与桥接运行时 `dsh-python-bridge`（`>=3.10`）。若下限还停在 3.8，「本机已有 Python 就跳过本体」会把 3.8/3.9 的机器带进一次**注定失败**的 pip 安装，而失败点落在 pip 的依赖解析里 —— 那句报错用户读不出能做什么。所以 `detect::PYTHON_MIN_VERSION` 取 `3.10.0`：老解释器一律判「没有可用的 Python」，改走「装新本体」那条路，并在日志里说明原因；这条边界的两侧由 `detect::parses_python_version_and_its_floor` 的单测钉住。

**为什么是裸 `markitdown` 而不是 `markitdown[all]`**（2026-10-17 收窄依赖边界）：`[all]` 会把 18 个 extras 全带上，其中 azure-ai-*（5 个包）、pydub、speechrecognition、youtube-transcript-api 这些桥接**根本不用**（Azure 转换要凭据、音频转写要 ffmpeg、YouTube 要联网抓字幕），却让每次「基本安装」多下载几十 MB、多出 20 个包的升级面。换成裸 `markitdown` 后**必须显式补回三个包**，否则 PDF / DOCX 转换会直接坏掉：`pdfminer-six` + `pdfplumber`（PDF 后端，缺一不可）与 `mammoth`（DOCX 唯一后端）；另补 `olefile` 保持 Outlook `.msg` 能力等价。

这三个在 markitdown 里是**可选导入** —— 缺了它不报错，只在真正转 PDF/DOCX 时才抛 `MissingDependencyException`。所以状态行的 `PY_BASIC_MODULES` 单独检查它们：只靠「markitdown 能 import」判断环境健康的话，缺了这三个包会显示「一切正常」而转换实际失败。

同理，`typing_extensions` 已从清单移除（纯传递依赖，不装也不会缺），`six` 从扩展包移除（`markdownify` 的传递依赖，单列只会多打印一行 `Requirement already satisfied`）。

`markitdown` 现在没有 extras 语法，不再有「带方括号的单个 argv 元素」这条约束。音频转写 / Azure 那类路径**优雅降级**（返回一句能看懂的话，不崩），纯文档格式不受影响；`markitdown_capabilities` 能报出当前到底哪些转换路径可用。

### Python 能力桥接（AI 真正能调用的部分）

**装上库 ≠ AI 能调用它。** 智能体跑在 Node 端的 DSH harness 进程里，不在本程序的 Rust 进程里；而内嵌的 DSH 页面按设计**拿不到任何 Tauri IPC 能力**（`capabilities/default.json` 明文禁止），所以这里没有捷径 —— 把两者连起来的是一个**跑在 DSH 内部的插件**。注册了哪些工具见下面「AI 能调到什么」，为什么选这条路而不是别的见设计说明。

「基本安装」结束后，程序会 ① 把桥接源码释放到 `%APPDATA%\com.dsh.desktop\py-bridge\`，② 把一个 Cordis **bundle** 释放到 `%APPDATA%\com.dsh.desktop\py-bridge-bundle\`，③ 在该目录跑 `npm pack`，再用 `dsh plugin --profile <实测 profile> add file:<tgz>` 注册**这个 tar 包**。profile 从环境变量 / `dsh --dump-config` 读；保留的 **`desktop`** profile 会被提前拒绝（CLI 对它直接报错），也**从不**手写 profile 的 `package.json` / `cordis.patch.yml`。

**为什么必须是 tar 包、不能是目录。** 直接注册目录会被 pnpm 记成一条 `link:` 软链接依赖。软链会让 `Test-Path "…\node_modules\@local\…\index.js"` 返回 `True`，看着一切正常 —— 但 DSH 是按名字去解析**真实解包**的包，软链不在它的解析范围内。这造成了整个项目里最难看的一次故障：状态行显示「已激活」、`Test-Path` 也是 `True`，而 AI 一个 Python 工具都看不到。真相只是 `dsh.log` 里的一行：

```
dsh: skipping profile bundle "@local/dsh-desktop-python-bridge":
Error: dsh: cannot resolve profile bundle "@local/dsh-desktop-python-bridge"
from the dsh installation or D:\DSH\Home\profiles\web
```

换成 `file:<tgz>` 之后 pnpm 会真解包，它自己的输出就是证据：`Replaced "@local/..." ("link:...") with "file:...tgz" from a different source.` 以及 `dependencies: + @local/dsh-desktop-python-bridge 1.0.0`。

**不要把自己加进 preset。** 早先的版本还往 `standard` 的子插件列表里 insert 了一行，理由是「会话的工具表只来自它自己 preset 合成出来的那棵树」。这个判断是错的：`dsh-tools` 的 `view(scope)` 先取 `this.layers.global.tools.entries()`（即 **Host 根**），再逐个叠加祖先层。真机的 `--dump-config` 看得很清楚 —— `dsh-github`、`dsh-Wallpaper`、`@opencode2dsh/dsh-plugin` 都只存在于根层、任何 preset 里都没有它们，而它们的工具此刻正在会话里正常使用。根作用域的注册本来就会被继承，所以动 preset 纯属白费功夫，还会覆盖用户在 Web 编辑器里改过的配置。

**AI 能调到什么**（12 个工具，单进程）：`convert_file_to_markdown`、`convert_files_to_markdown`、`markitdown_capabilities`、`read_excel_data`、`create_styled_excel`、`read_docx_text`、`generate_word_report`、`read_pptx_outline`、`add_resized_image_to_pptx`、`get_python_environment_info`、`describe_python_capabilities`、`execute_python_sandbox`。

- **单进程多工具。** `dsh_bridge.runtime` 只 import 一个入口模块，各工具模块在 import 期用 `@tool` 装饰器注册。共享同一个 MarkItDown 实例与同一个解释器正是要点所在 —— 另一个选择是每个库一个进程。
- **转换在进程内完成，但绕开 numpy。** `import openpyxl` 与 `import markitdown` 都会在**顶层**顺手 `import numpy`（两处都有 `try/except ImportError` 保护，属上游支持的降级路径），而 numpy 的 C 扩展在部分 Windows 机器上**每进程首次加载**要挂约 10 分钟。所以这两条 import 都套在 `utils.numpy_hidden()` 里：期间把 `numpy`/`pandas` 置为 `sys.modules[name] = None`（官方禁导入 idiom），退出时**只解除屏蔽、绝不替用户 import**，用户先做过数据分析则完全不动它。`xlsx`/`xlsm` 另走 openpyxl 原生转换，零 pandas 依赖。
- **只认本机文件。** 转换走 `MarkItDown().convert_local(...)`，每个路径都过一遍拒绝 `http(s)://` 的校验。一个能收 URL 的入口就是 SSRF 与远程内容注入的现成原语。
- **长正文不过 stdio。** 超过 `max_chars` 就把全文写进文件、只回 `{path, chars, lines, preview}`；DataFrame 只回 `head(20)` 加形状与列名。几 MB 的工具结果是最快把会话撑坏的方式。
- **沙箱边界**（`execute_python_sandbox`）：导入白名单 + 受限 builtins。`os` / `sys` / `subprocess` / `socket` / `shutil` / `ctypes` / `importlib` / `pickle` / 网络类模块一律拒绝，`eval` / `exec` / `compile` 与下划线属性访问同样拒绝 —— 不挡下划线属性的话，`getattr(x, "__class__")` 能摸到 `__subclasses__`，沙箱当场就没了；`__import__` 被替换成只按白名单放行的版本。**内置 `open` 与白名单里的办公/文档库（python-docx、openpyxl、PIL 等）仍可按路径读写文件 —— 沙箱不是文件权限边界**，文件权限归 DSH 自己的沙箱/审批层。`pandas` / `numpy` / `scipy` / `matplotlib` / `sklearn` **在白名单里但不强制安装**：没装时报的是普通 `ModuleNotFoundError`（「装一下就行」），与「被策略拒绝」读起来完全不一样。异常统一变成 `{ok: false, error}`，桥接进程必须扛过每一条。
- **能力发现。** 一段提示词段落列出当前实际装了哪些库。它的 `text` 是**提供函数**（`(context) => string`，每次组装提示词时重新求值）而不是静态文本，文本本身由 Python 侧生成（`describe_python_capabilities`），所以白名单与提示词不会各说各话。用户日后自己装了 `pandas`，**不用重启 DSH、也不用重载插件**，这段说明自动就多出 pandas。
- **生命周期。** Python 子进程由**插件**拉起而不是本程序，所以 DSH 一关它就没了 —— 不留孤儿进程，这边也不需要动 Job Object。看门狗按指数退避重启（最多 5 次）。

**首次安装 vs. DSH 已在运行。** `dsh plugin` 自己会初始化不存在的 profile，但它不能与 DSH 的首次启动在同一个 profile 上抢跑。所以：DSH **没在监听**时立即注册；**正在跑**时只写一个持久化的 `python_bridge_pending` 标记，由 `py_bridge::activate_pending`（挂在状态汇总报出 `running` 的那一处）在下次进入 DSH 时注册。这一步失败**绝不回滚 pip** —— 已经装好的库不该被说成「没装」，而是降级成「稍后自动激活」。

这个标记记着自己属于哪个 profile（`bridges_pending_profile`），只有那个 profile 才会消费它 —— 在重启之前切换 profile 不会把包装错地方。没有标记时，一个从未拿到桥接的 profile 会如实说「已安装但没注册」，而不是承诺将来会自动激活；见「Profile 管理」。

> **真机教训（2026-10-11，测试机）**：这个标记最初只是 config.json 里的一个单键（`write_config_key` 写入），而 `Config` 结构体里**没有对应字段** —— 任何一次「load → 整体写回」（保存首选项、`set_last_url` 等一切单键写）都会在反序列化时把它当未知键丢弃。实测后果：安装时 DSH 正在跑 → 留标记等重启；重启前一次「保存首选项」把标记抹掉；随后两次重启 `activate_pending` 都**静默返回、一行日志没有**，注册从未发生，`desktop.log` 与 `dsh.log` 双双空白，AI 看不到任何 Python 工具。现有三层防线：①标记是 `Config` 的正式字段（往返不丢）；②`save_config` 对它做「缺字段沿用磁盘值」兜底（与 `node_min_ack` 同款）；③`activate_pending` 的**自愈进门** —— 标记丢了，只要桥接代码已释放、Python 在、还没注册进 profile，就照样补注册；`find_python` 失败的出口也会留一行 `[py-bridge]` 日志。

**排障。** 按钮下方那行状态会报出阶段（`not-installed` / `needs-release` / `pending-activate` / `active`），**这一行没有手动部署按钮** —— 释放与注册一律由「进入 DSH 时自动激活」承担：DSH 没在跑时安装末尾就地装好，正在跑则挂标记等下次进入。注册失败会在下次进入 DSH 时自动重试，不必手动干预；细节看 `desktop.log` 里的 `[py-bridge]` 行。**如果重启 DSH 后连一行 `[py-bridge]` 都没有，说明激活链压根没跑 —— 这本身就是最重要的线索**：先查 `config.json` 里 `python_bridge_pending` 是否还在（它曾被整体保存抹掉，见上一段），再看桥接代码目录（`py-bridge\bridge_entry.py`）是否已释放（自愈进门靠它兜底）。桥接侧的失败（缺 `dsh_bridge`、协议版本不匹配）由插件记进日志并回显在提示里。宿主与 `dsh-python-bridge` 版本不一致会报 `protocol-mismatch`（`-32006`），而不是「静默一个工具都没有」。新注册的插件需要**重启 DSH** 才会加载。

**「已激活」但 AI 看不到工具时，别信状态行，直接查这三个地方**（这是上面那次 link: 故障留下的排查纪律）：

```powershell
# 1. bundle 是不是**真解包**进了 profile（软链也会让这条返回 True，所以要连 2 一起看）
Test-Path "D:\DSH\Home\profiles\web\node_modules\@local\dsh-desktop-python-bridge\index.js"
# 2. 依赖表里写的是 file:...tgz 还是 link:（link: 就是没装上）
Select-String -Path "D:\DSH\Home\profiles\web\package.json" -Pattern "python-bridge"
# 3. DSH 自己怎么说（cannot resolve = 第 2 条没修好；什么都没有 = 注册从未发生，看第 4 条）
Select-String -Path "D:\DSH\Home\logs\dsh.log" -Pattern "python-bridge|failed to import|cannot resolve"
# 4. 桌面端的激活链跑没跑 —— [py-bridge] 行只在 desktop.log，dsh.log 里永远搜不到
Select-String -Path "$env:APPDATA\com.dsh.desktop\desktop.log" -Pattern "py-bridge" | Select-Object -Last 10
```

> **曾经有过一颗「部署 / 重新部署」按钮，现已移除**：它做的事与自动激活完全重叠，留着只会让人误以为「装完还得再点一下」。更糟的是，状态行一旦说谎（`pending` 标记被当成了「已注册」，而实际一个工具都没注册），那颗按钮的存在会让人更不会怀疑 —— 界面上多一个可点的东西，就多一份「到底该点哪个」的心智负担。

#### 让你自己的脚本跳过 `magika` 模型

`magika` 是 `markitdown` 用来判文件类型的一个大 ONNX 模型。桥接本来就带一份自用的占位，现在这份占位同时作为 **`magika_stub.py`** 释放，并往解释器自己的 `site-packages` 写一个指向桥接目录的 **`magika-stub.pth`**。

对你的实际用处：用同一个 Python 跑脚本时可以

```python
import magika_stub          # 放在 markitdown 之前
import markitdown
```

从而跳过模型加载 —— 只做文档转换、不在乎精确类型判断时很有用。

两个细节值得知道：

- **路径是问解释器拿的**（`sysconfig` 的 `purelib`），不是猜的。基础安装与虚拟环境的 `site-packages` 布局不同，`py.exe -3` 更是根本不暴露根目录；猜的话会静默写到一个 Python 永远不会读的位置。
- **写 `.pth` 是尽力而为。** 写不进去（装在 `Program Files`、目录只读）只记一行日志，别的什么都不发生：桥接自己通过 `sys.modules` 拿到占位，**完全不依赖**这个 `.pth`。桥接代码重释或换了解释器之后，这个文件会自动补回。

### npm 缓存位置

Windows 上 npm 默认把缓存放在 **`%LOCALAPPDATA%\npm-cache`**（`C:\Users\<用户名>\AppData\Local\npm-cache`；Linux/macOS 是 `~/.npm`）。它和全局目录（`%APPDATA%\npm`）是两处不同的地方，`DSH 安装位置`改的是后者、动不到它 —— 所以缓存单独给了这一项，想把它挪到别的盘（或搬回来）就在这里填 / 清空。首选项里那一项旁边会显示两件事：**npm 配置里的值**与**实际生效的值**（被环境变量或项目级 `.npmrc` 覆盖时两者会不同，会明确标出 ⚠）。

这一项的做法与其它字段有一处本质区别：**它改的是 npm 自己的文件**。

- **落点是 `~/.npmrc` 的 `cache=` 一行**（文件路径问 `npm config get userconfig`，不是猜的），所以终端里的 npm 也会用这个位置；本程序代跑的 npm（装/更新 DSH、包列表、版本查询）**另外显式带 `--cache <目录>`**，这样日志里那行命令复制出来行为完全一致。
- **只动那一行，其余内容逐字保留**：注释、`registry=`、`_authToken=` … 全部原样（用「最小行编辑 + 原子替换」，与改 DSH `cordis.patch.yml` 时同一条原则）。这里刻意**不调 `npm config set`** —— 实测 npm 的 ini writer 会把文件里的注释吃掉。
- **留空 = 删掉那一行**，npm 回到默认位置（不是"设成默认值"，配置里不留痕）。
- **值限制**：绝对路径、无 `..`、盘符必须存在、不含 `< > " | ? *`、不落进 `Windows` / `ProgramData`、不能含 `%` `!`（要经 cmd.exe）、**不能含 `#` `;`**（npm 的 ini 把这两个字符当注释起点，实测 `cache=D:\a#b` 会被读成 `D:\a` —— 静默指向另一个目录），长度上限 **100 字符**：npm 会在缓存根之下再写 158 个字符的内容寻址路径（实测），超过经典 260 上限后资源管理器 / PowerShell 就删不动那棵树了（npm 自己还能写，但"清不掉"是更糟的结局）。
- **目录不由程序创建**：npm 会自己建（实测指向一个还不存在的目录也能装上）。

### 写入用户环境变量 DSH_HOME（自动，无开关）

**这是一条自动规则，不是设置项**：只要「DSH 家目录」不是默认的 `%USERPROFILE%\.dsh`，点「保存」后就把它写进 `HKCU\Environment` 的 `DSH_HOME`；改回默认值则自动删掉这个值。判据只有「是不是默认值」这一问（`config::is_default_home_dir`，大小写与尾分隔符不敏感），写 / 删的边界判断在 `detect::plan_home_env`（纯函数，边界用例有单测、CI 上执行）。默认值时**不写**：写进去也只是把 dsh 本来的回退目标重复一遍，平白多一个注册表值。

**它只影响你另外打开的终端，不影响本程序。** 本程序启动 DSH 时始终**显式注入** `DSH_HOME`（日常启动 `process.rs`、安全模式 `safe.rs` 都是 `cmd.env("DSH_HOME", …)`，覆盖继承来的用户级值；安全家目录还另由 `%USERPROFILE%` 推导），所以自动写入改变不了本程序自己的行为 —— 这也是安全模式与它无关的原因。

家目录就是默认值时不写，后果是：你自己的 cmd / PowerShell 里 `%DSH_HOME%` 未定义 —— `echo %DSH_HOME%` 会把 `%DSH_HOME%` **原样回显**，而那里敲的 `dsh` 沿「显式配置 > `$DSH_HOME` > `~/.dsh`」回退到**默认家目录 `~/.dsh`**。此时配置里用的也正是这个默认家目录，两边天然一致、不存在第二份设置（本机实测：家目录非默认而不写时，终端里的 `dsh --profile web …` 会去写 `~/.dsh\profiles\web\cordis.yml`，与本程序用的那份各存一份 —— 这正是要自动写入的理由）。

- **落点**：`HKCU\Environment` 的 `DSH_HOME`（`REG_SZ`，写**字面**路径，不展开 `%…%`）。只改当前用户、不碰系统环境、不需要管理员；写完广播 `WM_SETTINGCHANGE` —— **新开**的终端才拿得到，已开着的终端要新开（或重新登录）才生效。这与「写用户 PATH」是同一套手法。
- **改回默认 = 删值，但只删「本程序写过的」**：只有当现值指向本程序配置过的家目录（当前的、或本次保存前的那个）才删；你自己 `setx` 别处的值会**原样保留**并如实提示。归属判断在 `detect::plan_home_env`（见上，单测覆盖）。
- **失败如实报**：注册表被策略锁定 / 权限不足时，提示给出原因，不会假装值已经写进去或删掉了。
- **安全模式不受影响**：进入安全模式时 `DSH_HOME` 被覆盖成 `%USERPROFILE%\.dsh-safe`（进程级永远赢过用户级）；想在终端里手动进安全家目录，`set DSH_HOME=%USERPROFILE%\.dsh-safe` 即可。
- 首选项里**勾选框与它的长说明已移除**（用户要求），只保留那一行**当前用户环境变量的实际值**；未设置时会写明「新终端里的 `dsh` 会用默认家目录 `~/.dsh`」。

### 包源 registry 对齐（程序只提示，点按钮才改）

**为什么是按钮而不是开关**：`registry` 决定**今后所有安装流量去哪**，属于供应链敏感设置（改错 = 把安装引到别人的源）；它也不是需要持续维护的状态 —— 做成开关后每次保存都会重写一遍，反而会跟你手动 `pnpm config set` 改的值打架。所以读（零风险）由「安装/卸载」弹窗自动刷新，**写必须点一次**。

- **比什么**：在**同一个目录**下分别问 npm 与 pnpm「你实际会用哪个源」，不同才亮按钮。这个目录是 DSH 工作目录（= 家目录上一级；npm 在这里解析 `./.npmrc` —— **文件可以不存在**：找不到项目级配置时，生效源就回落到用户级 `~/.npmrc`。默认家目录是 `~/.dsh`，上一级恰好是 `~`，所以多数机器上比对的就是 `~/.npmrc`；家目录挪了位置同理）。状态行会把它写出来 —— registry 的答案随目录变，不写清楚在哪儿比较，就没法判断该不该动。想放一份**只影响 DSH** 的项目级配置，位置就是这个比对目录本身（家目录上一级）—— npm/pnpm 只沿「自身 → 祖先」方向找 `.npmrc`，放进**家目录里面**不会被任何一次安装读到；它也只影响 DSH 的安装，不影响你其它项目。
- **范围**：**只动 pnpm**，走 `pnpm config set registry <url>`。真机实测它**无条件**写 pnpm 自己的 `%LOCALAPPDATA%\pnpm\config\auth.ini`（在带 `package.json` 的项目目录里跑也一样，不会在项目里生成 `.npmrc`）；npm 那侧由项目 `.npmrc` / 用户 `~/.npmrc` 决定，本程序**一个字节都不碰**。
- **写完必核对**：重新读一次生效值，与目标不符就如实报错 —— 退出码 0 不等于生效值变了（项目级 `.npmrc` 或 `npm_config_registry` 环境变量仍可能压过它）。
- **原值可恢复**：对齐前先把 pnpm 的原值记进 `config.json`（单键写入，不走整份保存）；「恢复」把值写回、核对无误后**才**清记录。恢复的是"当时的生效值"，若 pnpm 本来就没有显式配置，恢复后会多出一条显式配置，但**生效值与对齐前完全相同**。
- **改的是什么、不是什么**：改的是**今后**安装记进锁文件的源；已生成的 `package-lock.json` / `pnpm-lock.yaml` **不会**被改写（要换源需重新生成）。各源的包都过 `integrity` 哈希校验，不会装到"不一样的包"，差别只有下载速度与镜像同步延迟。
- **只接受 `http(s)://`**：拒绝含空白、`#`、`;` 的值 —— `auth.ini` 是 ini 风格，`#` / `;` 是注释起点，会造成"写进去的值 ≠ 读回来的值"（与 `~/.npmrc` 的 `cache` 行同一个坑）。

### 参数与路径策略（保存时校验，每次使用时再校验一次）

这些配置项不是「一段文字」，而是能力：`dsh_path` / `npm_path` 会被**执行**；`extra_args` / `package_name` 会成为命令行参数；而 **DSH 家目录的上一级会被当作 DSH 进程的工作目录**（同时也是 `npm` 读取 `./.npmrc` 的位置）。由于 `config.json` 是明文的当前用户文件、且开机自启会静默按它执行，因此校验发生在**每一次使用点**，不只是点「保存」时。

- **参数**：拒绝 shell 元字符（`& | < > ^ % !` 与引号）。因为 `cmd.exe` 会对整条命令行二次解析，`a&calc.exe` 会变成两条命令。普通参数（`--host=127.0.0.1`、`--port`、`--no-open`、路径等）不受影响。
- **所有路径**：必须是带驱动器的绝对路径；拒绝 `\\服务器\共享`（UNC）—— 往共享写会触发 NTLM 认证而外泄凭据，从共享执行程序等于把可执行文件交给对端；拒绝含 `..` 的路径（直接拒绝而不是折叠规范化，否则 `C:\Windows\..\x` 会被洗白成合法路径）。
- **程序路径**：扩展名必须是 `.exe` / `.cmd` / `.bat`（`.ps1` 或无扩展名会走不可预测的文件关联），启动时文件必须真实存在，且不能位于 `%TEMP%` 内。
- **执行方式**：`.exe` 直接走 `CreateProcess`，链路上根本没有 `cmd.exe`；`.cmd` / `.bat` 这类 shim 只能经 `cmd.exe`，所以命令行由本程序自己拼装并逐令牌加引号，不依赖默认的字符串转义。
- **家目录**：不能是驱动器根目录、不能是用户目录本身或它的任一层父目录、不能在 `Windows` / `Program Files` / `ProgramData` 内。（Node.js 本身仍可以正常装在 `Program Files` —— 该限制只针对家目录。）
- 路径会被规范化后写回，磁盘上保留的就是通过校验的形态。

任一项不通过时，程序会拒绝启动/更新并在状态区显示原因 —— 被手改或被植入的 `config.json` 无法把「点一下启动」变成执行另一个程序。

### Webview 隔离与 CSP

DSH 网页界面属于不可信内容（它渲染模型输出），却以第二个原生 webview（label=`dsh`）的形式内嵌在主窗口的工具栏下方。有两条彼此独立的机制把它挡在特权面之外：

- **capability 用 `webviews` 绑定，而不是 `windows`。** Tauri v2 中，`windows` 一旦命中窗口标签，就会对该窗口内的**每一个 webview** 生效 —— 所以写 `windows: ["main"]` 等于把 `core:*` 同时发给内嵌的 DSH 页面。因此 `capabilities/default.json` 只列 `"webviews": ["main"]`（启动器自身的 webview），并刻意不写 `windows`，这也是官方对多 webview 窗口的建议。
- **它的 origin 属于 remote。** 内嵌页面加载的是 `http://127.0.0.1:<port>`，Tauri 将其判定为远程来源，而远程来源默认无法触达 `invoke_handler` 里的自定义命令，除非某个 capability 在 `remote.urls` 中显式放行。**永远不要给 `dsh` 这个 webview 加这种放行** —— 隔离成立靠的就是这一条加上面的作用域绑定。

启动器自身页面运行在严格 CSP 下（`script-src 'self'`，不允许 `unsafe-inline`/`unsafe-eval`，`object-src 'none'`、`base-uri 'none'`、`form-action 'none'`、`frame-src 'none'`（不可信内容无法被拉进特权文档）），资源协议（asset protocol）关闭。所有不可信字符串 —— DSH 输出、错误信息、检测到的路径 —— 一律用 `textContent` 渲染，绝不拼成 HTML。此外 Tauri 会在编译期为自身资源注入 nonce/hash，所以 `script-src 'self'` 无需放宽即可正常工作。

- **`freezePrototype` 是 `false`，这是有意为之、不是漏配。** 上游的 `freezePrototype` 加固会给**每一个** webview（包括内嵌的 DSH 页面）注入一段冻结 `Object.prototype` 的脚本，而 DSH 前端在它之下会坏掉：Monaco 主题服务会以 strict mode 给一个继承属性赋值（`target.constructor = …`），原型被冻结后抛 `TypeError: Cannot assign to read only property 'constructor'`，把会话渲染槽整体打崩 —— 表现为回复闪一下然后消失，而同一个页面在普通浏览器里完全正常。该加固的本义是防原型污染攻击被注入的 IPC 桥，但 `dsh` 这个 webview 没有任何 capability，本页面又是全本地静态页、从不把不可信文本变成 HTML，所以冻结在这里只有副作用、没有防护价值，故全局关闭。**请勿重新打开**；若未来 Tauri 提供按 webview 豁免该脚本的 API，可再评估只对 `dsh` 关闭。

> 桌面外壳的 CSP 与原型冻结，**保护不了 DSH 自己的 Web 应用**。任何渲染不可信模型输出的页面，在它自己的 origin 里就是注入目标 —— 对应的防线（每个插值都转义、绝不把数据拼成代码、让会话令牌不可被读取）必须落在 DSH 的 Web 应用里。

> Tauri 是以「往构建后的 HTML 里注入 `<meta http-equiv="Content-Security-Policy">` 标签」的方式下发这份策略的（见 `tauri-utils/src/html.rs` 的 `create_csp_meta_tag`），而不是 HTTP 响应头。按 CSP 规范，`<meta>` 里的 `frame-ancestors`、`sandbox`、`report-uri` 会被浏览器忽略，所以上面刻意没有列它们 —— 列出的每一条都是真正生效的。若将来确实需要防内嵌，得改用 `app.security.headers` 以 HTTP 头下发。

### 会话令牌的落盘与日志

DSH 的 next 频道会把监听地址打印成 `http://127.0.0.1:<端口>/?token=<base64url>`。这个 token 能换取 30 天有效期的签名 cookie —— 它就是你的 DSH 会话身份 —— 所以启动器把它当**凭据**看，而不是 URL 上无关紧要的一部分。

它仍然会被记住：**连接现有服务** 与 **页面重开** 这两个场景读不到任何进程输出，不记住就得让你重新认证一次。1.2.6（安全审查 M-2）改动的是「记住的东西在磁盘上不再可读」：

- **`config.json` 里存的是密文。** 地址先用 Windows DPAPI 加密（`CryptProtectData`，**CurrentUser** 作用域，另加一串应用专属熵），再以十六进制写进 `last_url_enc`。≤ 1.2.5 写在 `last_url` 里的明文会在下次启动时迁移成密文键，明文键随之删除。被手改或解不开的密文一律当「没有记录」（页面回落到裸 `http://127.0.0.1:<端口>`），而且**没有任何一条失败路径会回落成写明文** —— 加密失败就这次不记地址。DPAPI 是 Windows 的能力，本启动器也只发布 Windows 版。
- **日志里的值被脱敏。** 上面那个地址是 DSH 自己打到 stdout 的，原文会进 `desktop.log`、`<家目录>\logs\dsh.log` 和日志面板（面板上的「复制日志 / 复制错误信息」还能把它一键拷进剪贴板）。现在所有行在**写入文件、进面板、进剪贴板之前**统一过一道脱敏：任何 `token=` 参数的值都换成 `***`（你会看到 `?token=***`）。输出里的其它内容一字不改。
- **这层防护覆盖到哪、覆盖不到哪。** DPAPI 把密文绑定到你的 Windows 用户账户：同机上的其他用户、把文件拷出磁盘（备份、同步目录、支持包、截图）或整盘镜像都读不到它。但它**挡不住以你自己身份运行的其他进程** —— 熵是编译在二进制里的常量、不是秘密，你这次会话里的任何代码都能让 DPAPI 解密。「本用户下已经跑起来的恶意程序」不在这层防护的射程内；另外 DSH 自己仍然在进程内存里持有该令牌，换取到的会话 cookie 也存在 WebView2 的 profile 目录里。

### 配置写盘是原子的

`config.json`、`ui-language` sidecar、profile 的 `cordis.patch.yml` 与 DSH 的旧版 `settings.yaml` 现在统一**原子写盘**（安全审查 L-6）：新内容先写进**同一目录**下的临时文件，`fsync` 落盘后再用 `rename` 覆盖目标。这样崩溃 / 断电 / 被杀进程发生在中间时，磁盘上留下的是**改动前的那份完整文件**，而不是半截文件。这一点必须做，是因为旧实现是直接覆盖写（本质是「打开 + 截断 + 写入」三步），而半截 `config.json` 会被加载侧的 `unwrap_or_default()` 静默吞掉 —— 也就是「崩一次 = 所有设置被抹掉」。

- 临时文件用 `create_new` 创建：名字已存在时（可能是别人预置的符号链接）**直接失败**，绝不顺着链接写到别处去。它还必须与目标**同目录** —— `rename` 只在同卷内是原子替换，把临时文件丢到 `%TEMP%` 就完全失去意义了。
- 最后一步 `rename` 若被杀毒 / 备份 / 同步工具占住目标文件而失败，会做几次有界重试，仍失败就如实报成一次普通的写入失败。**绝不退化成非原子的直接覆盖**。需要说明的是：这是个健壮性修复、不是权限边界 —— 它消灭的失败模式是「丢设置」，不是「提权」。
- 将来移植到 Unix 时：当前几个调用点写的都不是敏感内容，用默认权限即可；若某个调用点需要 `0600`，必须先 `set_permissions` 再 `rename`（替换文件会换掉 inode，原权限位不会自动继承）。

### 用系统浏览器打开链接

打开一个链接是小事，坏事的方式却有两种：URL 的解析规则不可预期，以及「当前目录」里被塞进一个同名 exe——下面就是把这两扇门关上的改动。`open_in_browser`（首次运行向导、关于 / 帮助链接用到）改为把 URL 交给 `rundll32 url.dll,FileProtocolHandler`，不再用 `explorer <url>`（安全审查 L-5）。两者都是把 URL 作为真正的 argv 元素直传、都不经过 shell，但 `explorer` 首先是个文件管理器、其次才是协议启动器，它对含特殊字符 URL 的解析规则不如前者可预期；`rundll32 url.dll,FileProtocolHandler` 则直接走 `ShellExecute` 的 URL 处理路径。

`rundll32.exe` 还一律用 `%SystemRoot%\System32` 的**绝对路径**启动。`CreateProcess` 的搜索顺序里「当前目录」排在系统目录之前，裸名字等于把「往启动器自己的工作目录里放一个同名 exe」变成一条可执行路径 —— 没有任何理由为这行代码留这个口子。读不到 `%SystemRoot%` 时退回裸名，而不是干脆打不开链接；两种情况下都只放行 `http://` 与 `https://`。

## Profile 管理

**Profile** 就是一套具名的插件组合 + 属于它自己的补丁层。所有东西都在 `<DSH 家目录>\profiles\<名字>` 下；内置的框架 bundle 由 DSH 从安装目录解析，所以一个 profile 目录里只放「让这个 profile 与众不同」的东西——profile 与 profile 比，比的是差异，不是体量。

Profile 隔离什么、不隔离什么：

| | 范围 | 位置 |
|---|---|---|
| 插件（bundles、`package.json`、`node_modules`） | **每个 profile 独立** | `<家目录>\profiles\<名字>\` |
| 补丁层（`cordis.patch.yml`：供应商、语言、主题、各插件配置） | **每个 profile 独立** | `<家目录>\profiles\<名字>\cordis.patch.yml` |
| 框架 bundle（`dsh-base`、`dsh-web-app`） | 共享 | DSH 安装目录内 |
| 会话、存储、凭据、日志 | **共享** | `<家目录>\sessions\`、`<家目录>\.credentials.yaml` 等 |
| pnpm 的内容寻址仓库 | 共享 | `<盘符>\.pnpm-store\`（包是硬链接，两个 profile 不会把盘占两遍） |

会话共享是**有意**的，也值得记住：两个 profile 是两套**插件组合**，不是两个互不相干的账号。同一份家目录上同时跑两个 DSH 实例（比如 `web` 在一个端口、另一个 profile 在另一个端口），两边会写同一批会话数据。

### 切换 Profile

两个入口，走同一个后端命令：

- **托盘 → `Profile ▸`** —— 列出磁盘上找到的 profile，当前项打勾。
- **⚙ 首选项 → Profile 下拉** —— 同一份列表，下面一行显示当前 profile 与目录路径。

选中另一个 profile 会**重启 DSH**：启动器把 `profile` 写进 `config.json`，再重启进程让它加载新的插件组合。那一刻如果有会话在跑，会先弹一个**原生**确认框把这些任务列出来；点「取消」则配置与进程都不动。

下拉框有两件事做不到，都是刻意的：

- **它不参与「保存」。** 选中即生效，按「保存」不会改变它。（`save_config` 一律沿用磁盘上的 profile —— 这是刻意的守卫，因为过去一次整份保存会把用户手改的 profile 静默改回去。）
- **它选不了没有 Web 界面的 profile**，那些是置灰的。一个 profile 只能有一个 app bundle；往 headless 型 profile 里补 `dsh-web-app` **不会**让它变成 web 型 —— `--port` 仍是未知参数、端口上没有服务。启动器提前挡下这种情况，而不是让切换卡在就绪超时上。

### 新建 Profile

**⚙ 首选项 → 新建…**（或 **托盘 → `Profile ▸ 新建 Profile…`**，后者会先把窗口唤回来）。

- 名字只能用**小写字母、数字、`-`、`_`**，最长 64 个字符。
- 有几个名字会被拒绝：`desktop`（Electron 应用独占，见下）、五个内置模板名（`web`、`headless`、`acp`、`sdk`、`sdk-minimal`），以及 `backup` / `rescue` / `reserve` / `dsh-tui` —— 这几个被别的工具按约定占用。
- 新 profile 从**内置 web 模板**初始化：只有 base + web-app，别的什么都不装。启动器的界面语言与外观会写进新 profile，切过去不会把 DSH 界面重置成默认值。

#### 预装能力

新建弹窗把启动器自带的能力包做成勾选框：

| 能力 | 包 | 默认 |
|---|---|---|
| Python 桥接 | `@local/dsh-desktop-python-bridge` | 不勾 |
| Office 桥接 | `@local/dsh-desktop-office-bridge` | 不勾 |
| 记忆，技能与工具 | `dsh-tool-search` + `dsh-memory2skill` | **勾选** |

默认**只有「记忆，技能与工具」**勾上。前提不具备的能力（没装 Python、没装 OnlyOffice、桥接代码未释放）会置灰并说明原因；被置灰的默认项**保持未勾**，不会硬把它勾上。

这份清单是**表驱动**的（`src-tauri/src/capabilities.rs`）：新增一项能力 = 表里加一条 + 两条文案，弹窗会自动跟上，前端一行都不用改。

**不主动要的能力，绝不会被装进任何 profile。** 早期版本会把它们注册进「碰巧在启动的那个 profile」，于是每个新建的 profile 都悄悄多出四个从没要过的 bundle。现在只有在这里勾选、或者事后用「装能力…」补装，能力才会进 profile——启动器对插件不该有自己的口味。

### 给已有 Profile 补装能力

**⚙ 首选项 → 装能力…** 把同一份清单应用到**当前正在用的** profile。已装的能力会勾上并置灰，其余可勾。

这条路径会**停 DSH → 注册 → 再拉起来** —— pnpm 往一个正在被 DSH 读的 profile 里写，正是别处那些 pending 标记要避免的事，所以这个明确的安装动作要接受一次重启。有会话在跑时会拒绝，让你先等它结束，而不会从一个普通按钮上弹一个原生确认框吓你一跳。

### 归档 Profile

**⚙ 首选项 → 归档…** **不删除任何东西**：它把 `<家目录>\profiles\<名字>` 改名成 `<家目录>\profiles\.archived-<名字>-<YYYYMMDD-HHMMSS>`。改名是同卷原子操作，而且根本不进入目录 —— 这一点很关键，因为 profile 的 `node_modules` 里可能含指回安装目录的 junction。

归档后它会立刻从托盘与下拉里消失（名字开头的那个点就是「让 profile 列表看不见它」的开关）。**把名字改回去即可恢复。** 清理旧归档是用户自己在资源管理器里做的事。

有两类不能归档：**当前正在用的**那个（配置会指向一个已不存在的目录，下次启动静默回落到 `web`），以及**内置模板**（归档 `web` 会让 DSH 重建一个空的，用户的插件看起来就「没了」）。

### 为什么 `desktop` 永远不在列表里

`profiles\desktop` 可能真实存在 —— 官方 Electron 版 DSH 会写它。CLI 对它直接报错（`profile "desktop" is managed exclusively by the Electron application`，大小写不敏感），所以本启动器在每一份列表里都把它滤掉、新建时也拒绝它，而不是提供一个点了必然失败的切换项。

### 「已安装」与「已注册进这个 profile」是两件事

因为能力现在绑定到具体 profile，安装 / 状态面板里会出现以前不存在的状态：**包在这台机器上装好了，但这个 profile 从来没拿到它。** 三条状态文案如实说明这一点 ——「已安装，但当前 Profile 没有注册；新建 Profile 时可在「预装能力」里勾选，或到设置页点「装能力…」补装」。

`pending` 标记是另一回事：它意味着「DSH 当时在运行，注册被推迟了」，能力**会**在下次 DSH 启动时注册 —— 注册进**当初要求它的那个** profile。pending 标记记着自己属于哪个 profile，所以在那次重启之前切换 profile，也不会把包装错地方。

## 界面语言（Language）

启动器界面支持简体中文 / English 双语：

- 在 **⚙ 首选项 → 语言 / Language** 选择后保存：工具栏、状态区、弹窗、托盘菜单与所有启动器日志即时切换（无需重启 Desktop；重启后同样按配置生效）。选回「中文」即全部恢复中文。
- **DSH 自身界面**：保存时程序会把对应值写入 profile 的 `cordis.patch.yml`（DSH 0.2.x 从这一补丁层读取偏好 —— 旧版的 `<DSH 家目录>\settings.yaml` 已不再被它读取）：

  ```yaml
  - id: locale
    name: "@deepseek-ai/dsh-client-locale"
    config:
      preference: zh   # 或 en
  ```

  旧版的 `<DSH 家目录>\settings.yaml`（`locale: preference:`）也会**一并写出**，仍读它的 DSH 版本照常联动。两种写入都是最小改动方式，`cordis.patch.yml` 里的其他条目（providers、API key、注释）逐字保留。DSH 在启动时应用补丁，因此**需重启 DSH**（工具栏「⟳ 重启」）其界面语言才会变化；DSH 正在运行时切换语言，日志中会给出提示。
- DSH 的原始 stdout/stderr 与 npm 输出属于第三方程序内容，日志中原样呈现、不做翻译。

## 外观（Appearance：浅色 / 深色 / 跟随系统）

与 DSH 设置页「通用设置 → 外观」同一套语义，桌面端与 DSH 页面联动：

- 在 **⚙ 首选项 → 外观** 选择后保存：工具栏、状态区、弹窗、向导与原生标题栏即时换肤；「跟随系统」会订阅系统的深浅反转并实时响应（无需重启 Desktop；重启后同样按配置生效）。
- **DSH 页面跟随**：保存时程序把对应值写入 profile 的 `cordis.patch.yml`：

  ```yaml
  - id: ui-theme
    name: "@deepseek-ai/dsh-client-ui-theme"
    config:
      preference: light   # 或 dark / system（同级的 fontSize 等其他键原样保留）
  ```

  旧版的 `<DSH 家目录>\settings.yaml`（`ui-theme: preference:`）写入同一个值。DSH 0.2.x 在启动时解析补丁层、没有任何文件监视器，因此新值在 DSH 下次启动后生效；旧版 DSH 的 settings-file 提供器监视 `settings.yaml`，已打开的页面**实时**换肤。
- 写入同样是最小改动方式，只增改 `ui-theme` 条目里的 `preference`（与旧版的那一行），`fontSize` 等同级键与其余条目原样保留。
- 升级兼容：老版本 `config.json` 没有外观字段时，首次加载会读取 DSH 现有主题作为桌面端初值（先读 `cordis.patch.yml`，回落旧版 `settings.yaml`），升级本身不会改变 DSH 页面的外观；此后在桌面端保存即接管该值。
- 在 DSH 页面自己的设置里改外观只影响 DSH 端；桌面端以上一次「保存」的选择为准。

## 启动等待页的背景音乐

启动 DSH 时那段显示诗句的等待页平均要停留几十秒（冷启动甚至一两分钟），配一段背景音乐。三项设置在 **⚙ 首选项 → 启动音乐** 里合在一起，写入 `config.json` 的 `startup_music_enabled` / `startup_music_volume` / `startup_music_path`：

- **开关**（默认开）与**音量**（默认 60）：拖动音量时**正在播的那一段会立刻跟着变**，不必先点「保存」——保存只是把它落盘。
- **自选音乐文件**（默认空 = 内置曲）：点「浏览」选一个 mp3 / wav / m4a / ogg / flac（≤ 32 MB），在等待页只播一遍（不循环）；「恢复内置」清空该栏即可切回内置曲。

两种音源的分工：

| | 内置曲（默认） | 自选曲 |
|---|---|---|
| 来源 | 改编自肖邦《前奏曲》Op. 28 No. 7（公有领域），**Web Audio 现场合成** | 你指定的本地文件 |
| 依赖 | 无 —— 不带任何音频资源文件、不联网、不依赖系统解码器 | WebView2 能解码的那五种容器 |
| 何时失效 | 从不 | 文件被删/移动、超过 32 MB、磁盘读错 |

音乐**只播一遍，从不循环**：进入等待页淡入。曲子先于 DSH 就绪播完，剩余等待就是静音；DSH 先就绪（以及出错、端口被占用）页面切走，曲子继续播完这一遍再停 —— 余下 30 秒还是 4 分钟都由曲目决定，内置曲一遍约 52 秒，8 个乐句的收尾三连音稍作渐慢（第 6 句 ♩=52、第 8 句 ♩=47，其前两个音 ♩=52）。若想立刻安静，在首选项里把音量拖到 0 即时生效；再次点「启动」也会硬停上一轮再起新声。

**失败一律不静默**：自选曲读不出来时自动回落到内置曲，并在日志里写明原因；被系统自动播放策略拦下时（开机自启那条路没有任何用户手势）会提示，点一下窗口即开始播。

**为什么不直接让网页播本地文件路径**：那样需要打开 Tauri 的 `assetProtocol` —— 它是**刻意关着的**。打开它等于给内嵌的 DSH 页面（不可信的 `http://127.0.0.1:3080` 来源）也开了「读本机任意文件」的门。所以程序只读**那一个**已保存的文件（`read_startup_music` **不接受调用方传路径**，路径只从配置取），读成 base64 回传给前端转成 `blob:` URL 播放；CSP 也只为这件事单独放行了 `media-src 'self' blob:`，没有加 `file:`。自选曲的路径仍与其它路径字段共用同一把黑名单（绝对路径、非 UNC、无 `..`），并在**读取时再校验一次**——`config.json` 是明文文件，只在保存入口拦是不够的。

## 工具栏显示模式（Toolbar: pinned / auto-hide）

顶部那条工具栏有两种显示模式，在 **⚙ 首选项 → 自动隐藏工具栏** 里切换。选择写入 `config.json` 的 `toolbar_mode`（`pinned` / `auto`），下次启动按配置生效：

- **固定显示（`pinned`，默认）**：工具栏始终可见，内嵌 DSH 页面位于其下方。历史行为，也是从旧版本升级后的默认值，升级本身不改变使用手感。
- **自动隐藏（`auto`）**：工具栏默认收起在窗口之上，内嵌页面**占满整个窗口高度**；鼠标移到窗口顶部 8px 的触发条时工具栏滑出，鼠标离开工具栏 500ms 后收回。

**快捷键**：`Ctrl+Shift+H` 在两个模式间切换。注意它只在本启动器页面持有键盘焦点时有效 —— 焦点落在内嵌 DSH 页面里时按键由 DSH 自己处理，此时把鼠标移到窗口最顶部即可唤出工具栏。

**动画**：只用 `transform: translateY(-100%)` ↔ `translateY(0)` 配合 `transition: transform 0.25s ease-in-out`，**不动 `top` / `height` / `margin`**，所以走合成器线程、不逐帧触发重排。自动隐藏模式下工具栏带一层轻微投影，滑出时与内容区之间才有层次。

**实现原理（为什么不干脆用 CSS 叠层）**：内嵌的 DSH 页面不是 `<iframe>`，而是 Tauri 的**原生子 webview**——Z 序永远在启动器页面之上，位置与尺寸只能由 Rust 侧设置，没有任何 CSS 手段能让它给悬浮工具栏让位。于是这里的做法是让内容区**真的**铺满整窗，由外壳把工具栏画在它上方：

1. 前端通过命令 `set_toolbar_hidden` 把「工具栏是否隐藏」告诉 Rust；
2. Rust 用纯函数 `content_offset_for(模式, 是否安全模式, 是否隐藏)` 算出内嵌 webview 的 Y 偏移（固定 / 安全模式 = 工具栏高度 43.2px，自动隐藏且收起 = `0`），并同步它的位置**与高度**。**高度 = 客户区高 − 该偏移**，因此 `偏移 + 高度 == 客户区高` 在构造上恒成立。内嵌的是原生子窗口：若给它整窗高，底边就会越过父客户区 43.2px，而 Windows 裁掉的正是**页面底部可见的内容**，WebView2 却仍按拿到的高度布局，于是页面底部永远滚不到。这条不变量由纯函数 `content_height(client_h, top)` 及其 Rust 单测钉死；
3. 收起后网页顶部 8px 会被子 webview 覆盖，鼠标事件到不了启动器页面，因此**由外壳读系统光标位置兜底**：前端每 120ms 调一次 `probe_toolbar_hotzone`，Rust 侧取 `GetCursorPos` 的屏幕坐标、减去客户区原点、除以缩放比，判断光标是否回到顶部触发条内。这只是收起状态下的兜底轮询，鼠标在工具栏上时完全走普通 DOM 事件（`mouseenter` / `mouseleave`）。

另外两点：工具栏上的下拉菜单 / 弹窗打开期间禁止自动隐藏，否则菜单会连同工具栏一起滑走；收起是**两段式**的——先滑上去，260ms 动画走完后再把内容区扩到整窗，这段时间里鼠标回到顶部会取消收起。

**安全模式恒为固定显示（硬约束）**：「退出安全模式」按钮与琥珀色徽标就长在工具栏上，把它藏起来等于把用户困在安全模式里。因此做了四重保障：

- Rust 侧 `content_offset_for` 把 `safe_mode` 放在**最先短路的判断分支**；
- 命令 `set_toolbar_hidden` 做 `hidden && !is_active` 运算，并把**实际生效值**回传给前端用于纠偏；
- 进入安全模式时调用 `force_toolbar_shown` 清掉任何残留的收起状态；
- 前端首选项里的开关在安全模式下禁用，并提示「安全模式强制固定显示」。

**还有一处注意**：自动隐藏只在「DSH 页面已经就绪」时才真正生效。DSH 尚未启动 / 尚未就绪时，状态区就是全部内容，工具栏必须留着，所以此时仍按固定显示处理——若觉得「开了开关却没自动隐藏」，先看 DSH 是否已经跑起来。

## 窗口布局记忆（Window layout）

记住主窗口的**大小、位置与最大化状态**，下次启动原样恢复。用 Tauri 官方的 `tauri-plugin-window-state` 实现，**不自己写事件防抖 + JSON 读写**。

- **为什么必须是官方插件**：自研方案的坑不在保存、在**恢复** —— 显示器拔掉之后，磁盘上留下的坐标可能落在已不存在的屏上，窗口开出来在可见区域之外，用户只能去删配置文件。该插件恢复时会遍历当前显示器，只在某个显示器与「保存的位置 + 尺寸」**相交**时才套用坐标，这正是那条 Bug 的官方修法。本程序这边只负责「什么时候不该记」。
- **记哪三样**：`POSITION | SIZE | MAXIMIZED`。**刻意不记可见性（VISIBLE）** —— 默认「点 X 隐藏到托盘」，若把可见性也记下来，下次启动会恢复成「隐藏」，表现为托盘图标点不开窗口（正是 `show_main_window` 那套重绘兜底要救的故障）。装饰与全屏同样跟随 `tauri.conf.json`，不被历史状态改写。
- **状态文件**：`%APPDATA%\com.dsh.desktop\.window-state.json`（调用 `tauri-plugin-window-state` 的默认位置）。想「重置窗口布局」时，**先关掉本程序再删掉这个文件**，下次启动即回到 `tauri.conf.json` 的 1376×774 居中。文件内容损坏（手工改错、截断）会被当作「没有记录」，不会导致启动失败 —— 这也是不必手工清理历史文件的原因：格式不认识就等于没有。
- **安全模式完全不受影响**：进入安全模式会把日常 DSH 实例**整棵停掉**，再以独立家目录（`.dsh-safe`、3081 端口）全新启动一个安全实例 —— 在运行环境这一层就是一次干净的重新启动；但**桌面窗口不会重启**（仍是同一个窗口），所以两条路径分别做了隔离：以安全模式专用入口（`--safe` / `--safe-mode` / `DSH_SAFE_MODE=1`）启动时既不恢复也不保存；点按钮进入时先冻结日常布局（快照 + 落盘），再把窗口**重置为 `tauri.conf.json` 的默认几何**，安全模式期间无论怎么拖、怎么缩都不会写进磁盘，退出时日常布局原样回来。详见下节。
- 窗口尺寸按**物理像素**记录，位置在恢复时按当前显示器校验 —— 所以换 DPI、换显示器之后尺寸不会越用越走样。

## 默认端口（Default port）

- 默认端口为 **3080**。
- 可在首选项页修改；启动命令、健康检查轮询、内嵌 WebView 加载地址全部跟随配置端口。
- 示例：`http://127.0.0.1:3080`、`dsh web --port 3080`。
- 每次启动前检测端口占用；被占用时**绝不强杀未知进程**，面板提供「连接现有服务」「修改端口」「重新检测」。若 DSH 输出中给出不同实际地址（如 `dsh web: http://127.0.0.1:3080`），以实际地址优先加载。

## 版本频道检测（latest vs next）

程序用**一条命令**同时取回两个 npm dist-tag：

```text
npm view @deepseek-ai/dsh dist-tags
→ { next: '0.2.0-rc.1', latest: '0.1.0', … }
```

`latest` 是当前对所有用户发布的**稳定版**；`next` 是**下一版的 beta**——版本号比 `latest` 更新，用于提前试用与收集反馈，可能带不兼容改动。弹窗在两个选项之上就把这层含义写明了，不留给用户猜。程序把本地已装版本与两者中的「最新」比较（**两标签都存在且不同 → 以 next 为准；否则以 latest 为准**）：

| 状态栏显示 | 含义 |
|---|---|
| `0.2.0-rc.1（已是最新）` | 已装的就是两个频道里最新的那个，无需更新 |
| `0.1.0 → 0.2.0-rc.1` + 「可更新 next」 | next 比已装版本更新（且 next ≠ latest） |
| `0.1.0 → 0.1.5` + 「可更新」 | latest 有新版；该包没有独立的 next 频道（或 next 与 latest 相同） |
| `0.1.0（更新状态未知）` | 本地版本读到了，但 registry 查询失败（原因写进日志） |
| `未知` | 本地版本都读不到，无从比较 |

检测在每次程序启动、以及 DSH 服务启动/重启后自动进行，并带 60 秒冷却，不会反复敲 registry —— 因此没有也不需要「手动检查版本」按钮。两个频道的原始版本号都会写进日志。

## 更新 DSH（Update DSH）

点工具栏「⤓ 更新 DSH」→ 弹窗里列出 **latest 与 next 两个频道及其当前版本号** → 选一个 → 确认 → 停止服务 → 执行安装 → 成功后自动重启 DSH。

**不论现在装的是哪个版本，两个频道都可以任选。** 想试更新的东西就选 `next`，想退回旧的稳定版就选 `latest`：弹窗不会因为「你已经装了某个版本」而禁用任何一个选项。最终执行哪条命令完全由你的选择决定：

| 频道 | 实际执行的命令 |
|---|---|
| `latest`（稳定版） | `"<npm>" install -g @deepseek-ai/dsh@latest` |
| `next`（下一版的 beta，更新） | `"<npm>" install -g @deepseek-ai/dsh@next` |

- 弹窗默认选中**较新的那个频道**（也就是状态栏指向的那个），因为点「更新」的人通常就是要最新版。已装最新版时**不会**默认帮你选另一个频道——那等于替你偷偷做了降级，代价比「原地重装一次」大得多；另一个频道就在下面一格，点一下即可，并且带着自己的版本号与「较旧」标记。
- 每个参数都作为独立 token 传给 npm（见「参数与路径策略」）。频道本身**不是可配置项**：后端只接受字面量 `latest` 与 `next`，其余一律拒绝，所以这个选择框无法被当作参数注入的入口。具体版本号由 npm 在安装时向 registry 解析，所以即使某个频道的版本号显示为「未知」（查询失败），也照样可以选择安装。
- **⚠ 无论升级还是退回，都请先备份 DSH 家目录（默认 `%USERPROFILE%\.dsh`）。** 弹窗里显示的是你当前**实际配置**的路径，日志在安装开始时还会再提醒一次：新版本可能改写配置/会话格式；而退回旧版本同样可能读不懂新版本写下的东西。
- 安装期间**页面中央实时显示进度**（「已获取 N 个包文件 / 用时」+ npm 输出滚动，同时写入日志，来源标记 `update`）；期间其他按钮禁用。
- 「检测全局包名」（`npm list -g --depth=0`）可确认包名。

## 卸载 DSH

**最省事：工具栏「安装/卸载」弹窗里的「Node.js，pnpm与DSH → 卸载 DSH…」。** 确认弹窗里会列出「会被删除」与「不会被删除」各是哪些，执行完逐条给出结果（删了什么、留了什么）。它比终端里的 npm 多做的两件收尾正是 npm 不会替你做的：回收**变空的** `@deepseek-ai` 目录（npm 只删包，留下一个空 scope 目录），以及把 `~/.npmrc` 里那行由本程序写入的 `prefix=` **原路退回**（写之前没有这一行就删掉，写之前你本来配过就恢复成原值）。卸完会追问一次是否顺带卸载管理插件用的 pnpm；选「保留」时最终页会给出手动卸载命令。

也可以就用最普通的 npm，不需要任何额外参数 —— 包括你在向导里把 DSH 装到了自己指定的目录：
```
npm uninstall -g @deepseek-ai/dsh
```

之所以能这样，是因为向导会把所选目录记为 npm 的全局目录（用户级 `~/.npmrc` 里的 `prefix=` 一行，见「引导安装 DSH 的安装位置」），于是 npm 去的地方与 DSH 实际所在的地方是同一个。注意这种方式**不会**回收空掉的 `@deepseek-ai` 目录，也不会退回 `prefix=` 那一行（npm 不知道那行是谁写的）—— 想连收尾一起做，用上面的界面入口。

**收尾清理不依赖「DSH 装在自定义目录」。** 卸载时程序按 `dsh.cmd` 的实际位置确定要清理哪个目录，npm 当前的全局目录、`~/.npmrc` 里的 `prefix=` 只作兜底 —— 所以**装在 npm 默认全局目录里（向导装完后的常态）同样会回收那个空掉的 `@deepseek-ai` 目录**。若三条线索都取不到（例如 dsh.cmd 已不在、npm 起不来），结果清单里会如实写一行「未执行」，并把原因记进日志，不会假装已经清理干净。

**pnpm 会连它自己的安装目录一起清理。** pnpm 不一定装在 npm 全局目录里：向导的一键安装走 `npm install -g pnpm`（落在 npm 全局目录），而 corepack 或 pnpm 官方独立安装版会把脚本放在 `PNPM_HOME` 下（Windows 上常见于 `…\nodejs\pnpm\`）。程序两种形态都认得（`pnpm` / `pnpm.cmd` / `pnpm.CMD` / `pnpm.ps1` / `pnpm.exe`，目录根部与同名子目录都查），并把**脚本、`node_modules\pnpm` 与 `node_modules\.bin\pnpm*` 一并删除**。注意：`PNPM_HOME` 目录本身**不会**被删（里面可能还有 corepack 等其它东西），系统目录（如 `C:\Program Files\nodejs`）下的删除可能需要管理员权限，失败时结果清单会逐条列出哪个文件没删掉及原因。

判定「pnpm 是否删掉」同样以磁盘为准：`npm uninstall -g` 在「那个目录里没装它」时也返回退出码 0（输出只有 `up to date`），所以程序核对的是**整组脚本与包目录是否都已消失**，npm 漏删 `pnpm.ps1` 之类的情况不会被当成成功。

如果你装 DSH 的版本**早于这个行为**，npm 的答案与 DSH 实际的目录可能仍然不一致。两种补救方式 —— 先指一次目录再卸载：

```
npm config set prefix "D:\你的\全局\npm"      # dsh.cmd 所在的那个目录
npm uninstall -g @deepseek-ai/dsh
npm config delete prefix                     # 可选：改回 npm 默认
```

或者只对那一条命令指定（不想动配置时用这个；`--prefix` 放在子命令之后、包名之前即可）：

```
npm uninstall -g --prefix "D:\你的\全局\npm" @deepseek-ai/dsh
```

**升级本程序后再点一次「更新 DSH」也会自动补上这一步**（更新会把 `dsh.cmd` 实际所在的目录写进 `~/.npmrc`），之后裸卸载即可。

有意保留的东西：**DSH 家目录**（默认 `%USERPROFILE%\.dsh`，里面有你的会话与凭据）、**DSH 的插件数据**、以及 **DSH Desktop 本身**（在「应用和功能」里单独卸载）。至于 `~/.npmrc` 里那行 `prefix=`：由本程序写入的会被退回；如果是你自己 `npm config set prefix` 写的，界面卸载会**原样保留**（删掉会让你其它全局包集体「找不到」），此时想回到 npm 默认全局目录就 `npm config delete prefix`，注意那些装在自定义目录里的包需要重装到默认目录。

## 安全模式（Safe Mode）

类似操作系统的安全模式：用一个**独立、纯净的家目录**启动 DSH，专门用来检查和修复日常模式环境的问题。入口是工具栏「更新 DSH」与「日志」之间的「🛡 安全模式」按钮。

**机制**：等价于 `DSH_HOME="%USERPROFILE%\.dsh-safe" dsh web --port 3081 --no-open`。`.dsh-safe` 与日常 `.dsh` 平级（不放 app_data_dir）；DSH 在「家目录里除凭据文件外全空」时会自动重建全部原厂配置。

**进入流程**（点一下按钮，全程日志可见）：

1. **预检**：先完整停掉日常实例（`taskkill /T` 带走 node 子进程）并确认日常端口已释放、3081 空闲；任何一项不满足都**提示并拒绝进入，绝不强行**（更新进行中同样拒绝）。
2. **基线重置**（首选项开关，**默认关闭**）：关闭时**沿用**已有的 `.dsh-safe`——上一轮安全模式的配置与日志保留下来；开启时把已存在的 `.dsh-safe` 整目录重命名为 `.dsh-safe-archive-<YYYYMMDD-HHMMSS>` **归档（绝不删除）**，再重建空目录，从而让每次进入都是恒定的原厂基线。首次进入（目录还不存在）两条路径结果相同：都是只含凭据的空家目录。
3. **凭据借用**：把日常家目录的 `.credentials.yaml` **覆盖拷贝**进 `.dsh-safe`（每次进入都重新拷，保证拿到当前有效密钥）。这是唯一被拷贝的文件；源文件缺失/为空不阻塞进入（横幅提示，DSH 走首跑流程）。**内容不写任何日志、不经 IPC 给前端、不进环境变量**；Unix 下收紧为 0600。
4. **启动**：spawn 子进程（额外注入 `DSH_DAILY_HOME=<日常家目录>`，让修复 agent 天然知道修复目标；只有路径，绝无密钥），复用日常模式同一套输出解析 / 就绪等待 / 页面内嵌逻辑加载 3081 的认证 URL。

**视觉区分**：窗口标题加「[安全模式]」前缀，工具栏切换琥珀色并显示「🛡 安全模式」徽标；进入后弹出引导横幅（当前处于安全模式 / 日常家目录路径 / 凭据借用结果三件事）。安全模式下日常控制按钮禁用；工具栏也**强制固定显示**，首选项里的「自动隐藏工具栏」在这期间不生效 —— 退出按钮与徽标就在工具栏上，收起它等于把人困在安全模式里（见「工具栏显示模式」）。

> 琥珀标记是**立即**落上的，不存在「刚进安全模式时工具栏还是灰的、点一下才亮」这种中间态。这里曾经有过一段竞态：安全实例就绪时外壳先广播「运行中」再挂载内嵌页面，前端会在收到「已进入安全模式」之前先按日常模式重算一次工具栏，于是工具栏按自动隐藏规则滑走、露出底下那条日常模式的浅灰底衬。现在改成状态一到就同步落标记（早于所有工具栏 / 按钮判定），另加一条纯 CSS 兜底（`body.safe-mode.tb-auto` 下强制工具栏留在原位、底衬直接隐藏），双保险。

**窗口布局**：窗口记忆与安全模式严格隔离。安全模式是一次独立环境的重新启动 —— 日常 DSH 实例被整棵停掉、安全实例用独立家目录在 3081 全新启动；但桌面外壳与窗口本身不重启，所以隔离由窗口记忆侧显式接管：进入时日常布局被冻结（快照 + 落盘）、窗口重置为 `tauri.conf.json` 的默认大小与位置；安全模式期间对窗口的任何拖动 / 缩放都**不会**写进磁盘；退出安全模式（含从安全模式直接退出程序）时，日常布局原样恢复。见「窗口布局记忆」。

**退出与修复验证闭环**：「退出安全模式」会 kill 安全实例（Child 句柄在 Tauri State 中，应用退出/窗口销毁同样兜底清理，强杀场景由 Job Object 在内核层结束进程树，绝不留孤儿进程占 3081），然后按日常模式既有路径重启；若日常实例在「修复验证等待」（默认 80 秒，首选项可调，0 = 关闭）内未就绪，提示「修复可能未成功」并提供一键**返回安全模式**。

**日志**：安全实例的输出实时进「日志」面板并落 `desktop.log`，但**不**往 `.dsh-safe` 里写镜像文件（保持「除凭据外全空」的原厂基线）。

## 日志（Logs）

两份日志都在用户目录下（无需管理员权限），超过 5MB 自动滚动为 `*.old`：

| 日志 | 路径 | 内容 |
|---|---|---|
| Desktop 日志 | `%APPDATA%\com.dsh.desktop\desktop.log` | launcher/update/setup 事件 + DSH stdout/stderr 镜像 |
| DSH 输出日志 | `%USERPROFILE%\.dsh\logs\dsh.log` | DSH 原始输出（跟随家目录设置：`<家目录>\logs\dsh.log`） |

UI 支持：「日志」实时面板（自动滚动/清空）、**打开日志目录**、**复制错误信息**（错误/端口占用状态下出现）、**复制日志**。DSH 的 stdout/stderr 绝不隐藏：实时进日志面板并同时写入上述两个文件 —— 唯一的例外是 DSH 认证地址里的会话令牌，它在进面板、进剪贴板、写进两个文件之前都会被脱敏成 `?token=***`（见[会话令牌的落盘与日志](#会话令牌的落盘与日志)）。

## 故障排查（Troubleshooting)

- **未找到 Node.js** — 到 <https://nodejs.org> 安装 LTS（或用首次运行向导一键安装），装完重启本程序即可（首选项里的「自动检测」只重新跑一次检测、把结果显示在日志里）。
- **未找到 npm** — 通常装好 Node.js 即有；npm.cmd 与 node.exe 同目录（如 `C:\Program Files\nodejs\npm.cmd`）。
- **未找到 DSH** — 执行 `npm install -g @deepseek-ai/dsh`（或用向导一键安装）；`dsh.cmd` 通常在 `%APPDATA%\npm\`（若向导里换过安装位置，就在你选的那个目录里），路径由程序自动检测，无需手填。
- **端口被占用** — 选「连接现有服务」（若是另一个 DSH 实例）、在首选项中修改端口、或在任务管理器自行处理占用进程；本程序绝不强杀。
- **DSH 启动超时** — 冷启动慢属正常；调大超时或设为 `0`（进程活着就一直等）。
- **DSH 启动后立即退出** — 看红色错误行（最后一条 stderr）与完整日志；常见原因：家目录配置错误、全局安装损坏、DSH 自身配置冲突。
- **配置路径无效** — 错误会给出具体路径；安装位置 / npm 缓存 / DSH 家目录都能在首选项直接改（npm / dsh 的程序路径没有输入框，装好 Node.js / DSH 后由自动检测补上）。
- **关了窗口还在运行** — 默认点 X 是隐藏到托盘；请用托盘菜单「退出」。可在首选项「点击窗口 X 时」修改行为。
- **托盘点不开窗口** — 现已实现 show/unminimize/set_focus + 重绘兜底；如仍遇到，请附 desktop.log 反馈。
- **窗口大小/位置想重置（或窗口跑到了屏幕外）** — 关掉本程序，删掉 `%APPDATA%\com.dsh.desktop\.window-state.json`，下次启动即回到 1376×774 居中。正常拔插显示器不需要这么做：恢复时插件只会套用「与当前某个显示器相交」的坐标。见「窗口布局记忆」。
- **更新失败** — 查看日志里 npm 的完整输出；多为网络问题或全局目录权限不足（本程序从不请求管理员权限）。若命令执行成功但 DSH 行为异常，通常是配置被**另一个版本**写过：先用安装前备份的 DSH 家目录还原，再重试。
- **WebView2 缺失** — NSIS/MSI 安装包会引导安装 WebView2 运行时。

## FAQ

**内置 Node.js 或 DSH 吗？**
否。既不内置也不嵌入，更不部署便携运行时；程序只使用你自己安装的官方版本（必要时引导你在线安装官方包）。

**配置存在哪里？**
`%APPDATA%\com.dsh.desktop\config.json` —— 当前用户目录，无需管理员权限，绝不在 Program Files。

**`latest` 和 `next` 有什么区别？我该装哪个？**
它们是 npm 的 dist-tag，不是具体版本号。`latest` 是**稳定版**（直接 `npm install -g @deepseek-ai/dsh` 装到的就是它）；`next` 是**下一版的 beta**——版本号比 latest 更新，供提前试用，可能带不兼容改动。程序用一条 `npm view <包名> dist-tags` 同时读到两个值，只要两者不同就把 `next` 视为「最新可用版本」——所以你装的若不是 `next`，状态栏就会提示有更新。弹窗里两个频道随时都能选，不受当前已装版本限制：想试新版选 `next`，想退回旧稳定版选 `latest`；两个方向都建议先备份 `%USERPROFILE%\.dsh`。见「更新 DSH」。

**用什么端口？**
默认 3080，可在首选项页修改（1~65535，带校验）。见「默认端口」。

**会管理不是它启动的 DSH 进程吗？**
不会。只按 PID + Job Object 结束自己启动的进程树；外部服务只能「连接查看」，退出时不受影响。

**关闭窗口等于退出吗？**
默认不是——隐藏到托盘。可在首选项把关闭按钮改为「退出程序」。

**为什么开机自启要等 15 秒？**
刚登录时磁盘 IO 高峰、Node/网络未必就绪，延迟可避免大多数超时失败；等待期间点「停止」可取消。

**以前能用，现在 DSH 启动不起来了——会是 Node.js 版本的问题吗？**
有可能：如果你的 Node.js 低于 24.22.3（例如 21.x）。本程序现在会直接拒绝这类启动，并告诉你检测到的版本与要求的版本，而不是只显示 DSH 那段看不懂的退出信息；按提示到 <https://nodejs.org> 安装当前 LTS（官方安装包覆盖原目录，PATH 不变），装完重启本程序即可。详见「Node.js 版本检查」。

**工具栏不见了 / 鼠标移到窗口最顶部才出来？**
这是「自动隐藏工具栏」模式（⚙ 首选项里可关闭）。它默认收起在窗口之上，鼠标进入窗口顶部 8px 的触发条时滑出，离开工具栏半秒后收回；`Ctrl+Shift+H` 可快速切回固定显示。注意两点：自动隐藏在 DSH 页面**就绪之后**才生效（DSH 还没跑起来时工具栏一直显示）；快捷键只在本启动器页面持有焦点时有效，焦点落在内嵌 DSH 页面里时请把鼠标移到窗口最顶部。见「工具栏显示模式」。

**为什么安全模式下工具栏不能自动隐藏？**
「退出安全模式」按钮与琥珀色徽标就长在工具栏上，收起它等于把人困在安全模式里，所以安全模式**强制固定显示**，首选项里的开关在这期间也会被禁用。见「工具栏显示模式」。

**我原来用的是「记忆，技能与知识库」，怎么变成别的了？那 `dsh-kb` 呢？**
那一块已更名为**记忆，技能与工具**，现在装的是两个插件：`dsh-tool-search` 与 `dsh-memory2skill`。旧的 `dsh-kb` 不再随程序分发。如果它还在你的 profile 里（从更早版本装过），会照原样继续工作 —— 本程序只是不再提供安装它。想去掉的话走 DSH 自己的插件页，或 `dsh plugin --profile <名字> remove dsh-kb`。见「记忆，技能与工具」。

**某个 profile 显示「已安装，但当前 Profile 没有注册」，是坏了吗？**
不是。这是「全局装好了、但从来没给过**这个** profile」的正常状态。能力是按 profile 按需勾选的：到 **⚙ 首选项 → 装能力…** 补装，或者新建下一个 profile 时勾上它。见「Profile 管理」。

## 许可证（License）

以 [MIT 许可证](LICENSE) 发布。
