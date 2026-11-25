# 跨平台「用外部程序打开文件」平台能力调研

> 范围：KairosEngine 编辑器（Rust + egui，开发机 macOS 15.3.1）。只核实平台能力与一手来源，不涉及实现。
> 标记约定：**已核实**＝读过一手文档/源码或本机实测；**未核实**＝未找到可靠一手来源，不能作为设计依据。

## 能力矩阵

| 能力 | Windows | macOS | Linux |
| --- | --- | --- | --- |
| 系统默认打开 | 已核实：`ShellExecuteEx` 用默认 verb（`lpVerb=NULL` 即 open） | 已核实：`NSWorkspace.open(_:configuration:completionHandler:)`（10.15+）或 `open(1)` | 已核实：`xdg-open` 或 `gio open`（xdg-open 内部按 DE 分派） |
| 指定 app 打开 | 已核实：`CreateProcess(app.exe, "file")` 最通用；`ShellExecuteEx` 无「指定 app」verb | 已核实：`open(_:withApplicationAt:configuration:completionHandler:)`（10.15+）、`open -a`；旧 API `openFile(_:withApplication:)` | 已核实：GLib `GAppInfo.launch_uris()` 或 `gio launch foo.desktop file`（后者以一手文档核实不足，标未核实） |
| 每次询问（系统选 app） | 已核实：`SHOpenWithDialog`（Vista+）；`ShellExecuteEx` + `openas` verb 亦存在（Chromium 源码为佐证） | **无公开系统 API**（未核实有无私有方案）→ 用 `osascript` 的 `choose application` 或自绘 picker | 已核实：portal `org.freedesktop.portal.OpenURI.OpenFile` 的 `ask` 选项（接口 v3+）；无 portal 时无系统级能力 |
| 枚举候选 app | 部分：`AssocQueryString` 只返回默认关联的一个；`SHAssocEnumHandlers`/`IAssocHandler` 可枚举（文档 URL 未核实）；注册表 UserChoice/OpenWithProgids | 已核实：`urlsForApplications(toOpen:)`（macOS 12+，本机实测 `.txt` 返回 15 个 app） | 可行但非「系统 API」：`GAppInfo.get_all_for_type()` 或自行解析 mimeapps.list + .desktop `MimeType=`（已核实文档/规格存在） |
| DE 检测 | 不适用（只有壳） | 不适用 | 需要：`XDG_CURRENT_DESKTOP`/`DESKTOP_SESSION`（xdg-open 的 DE 探测，逐行未核实） |
| detached 启动 | GUI app 默认独立：不需要特殊 flag；console 子进程用 `CREATE_NO_WINDOW`/`DETACHED_PROCESS`；`CREATE_NEW_PROCESS_GROUP` 隔离 Ctrl+C（已核实） | `NSWorkspace`/`open -a` 由 LaunchServices 启动，不是编辑器子进程（已核实 `open(1)` 语义）；直接 spawn 需自行 wait | spawn 后不 wait 会留 zombie（wait(2)）；double-fork+setsid 或 `posix_spawn` 的 setsid flag（未核实具体 flag 名/版本） |

## 1. macOS

### 1.1 能否触发系统「打开方式」弹窗
- 未发现苹果公开 API 能弹出 Finder 同款「打开方式」面板：`NSWorkspace` 文档中的 open 系列方法都是「默认 app」或「指定 app」，没有 chooser（未核实＝未找到，非确认不存在）。
- AppleScript：`choose application` 是 Standard Additions 的用户交互命令，可弹系统 app 选择器，再由编辑器以 `open -a` 或 NSWorkspace 启动。来源：AppleScript Language Guide《Commands Reference》 <https://developer.apple.com/library/archive/documentation/AppleScript/Conceptual/AppleScriptLangGuide/reference/ASLR_cmds.html>（已核实该命令存在）。
- 不要用「让 Finder 执行打开方式」这类自动化：向其它 app 发 Apple Event 受 TCC「自动化」授权约束，hardened runtime 下需 `com.apple.security.automation.apple-events` entitlement（已核实其定义：「may prompt the user for permission to send Apple events to other apps」）<https://developer.apple.com/documentation/bundleresources/entitlements/com.apple.security.automation.apple-events>，且 Info.plist 需 `NSAppleEventsUsageDescription`（已核实）<https://developer.apple.com/documentation/bundleresources/information-property-list/nsappleeventsusageDescription>。是否所有 Finder 脚本命令都要求该授权：未核实；可靠性上不建议依赖。
- 结论：macOS 的「每次询问」要么自绘 picker（推荐，和 `urlsForApplications` 天然配套），要么 `osascript`+`choose application`（引入子进程与 AppleScript 依赖）。

### 1.2 枚举与启动 API
- 枚举：`NSWorkspace.urlsForApplications(toOpen:)`，macOS 12.0+，返回能打开该 URL/UTType 的所有 app 的 URL 数组（已核实文档，`introducedAt: 12.0`）<https://developer.apple.com/documentation/appkit/nsworkspace/urlsforapplications(toopen:)-ualk>；本机 JXA 实测该 selector `URLsForApplicationsToOpenURL` 对 `x.txt` 返回 15 个 app（已实测）。objc2-app-kit 0.3.2 的绑定名为 `URLsForApplicationsToOpenURL:`（按任务背景采信，未逐行核对 docs.rs 源码）；该方法对应旧 macOS 版本、是否 deprecated 未核实。
- 启动（指定 app）：`func open(_ urls: [URL], withApplicationAt applicationURL: URL, configuration: NSWorkspace.OpenConfiguration, completionHandler: ...)`，macOS 10.15+（已核实文档；ObjC selector `openURLs:withApplicationAtURL:configuration:completionHandler:`）<https://developer.apple.com/documentation/appkit/nsworkspace/open(_:withapplicationat:configuration:completionhandler:)>。另有旧版 `openFile(_:withApplication:)`/`openURL:withApplication:`（已核实存在，已废弃，不建议新代码使用）。
- 启动（默认 app）：`NSWorkspace.open(_:configuration:completionHandler:)`，或 `open(1)`；`open` 的语义是「等价于双击」（已核实 man open）。
- 实现建议：`/usr/bin/open -a <app> <file>` 与 `open <file>` 都可用（绝对路径，见 §5）；它比直接 `Command::new(app/Contents/MacOS/xxx)` 更稳，因为走 LaunchServices 会正确处理已运行实例、activation、文档打开事件。

### 1.3 .app bundle 与 bundle 内 CLI 的差别
- `.app` 是 bundle 目录（含 `Contents/Info.plist`、`Contents/MacOS/<CFBundleExecutable>`）；`open -a` 接受的是 **bundle 路径或 `-b` bundle id**，由 LaunchServices 启动，编辑器不持有子进程。
- bundle 内的 CLI/辅助程序必须用绝对路径直接 exec（`Contents/MacOS/...` / `Contents/Helpers/...`），它没有 LaunchServices 的 app 语义（无 activation、无 Apple Event 的 open documents、可能不在 PATH）。Apple 的 Bundle Programming Guide 对目录约定有描述，本次未逐页核实 → 未核实。
- 结论：对「给用户一个可枚举候选 + 启动」的场景，统一按 app bundle（URL）建模，启动走 NSWorkspace/`open -a`；bundle 内 CLI 只作为用户手动指定的兜底。

## 2. Windows

### 2.1 Open With 弹窗
- 官方途径：`SHOpenWithDialog(HWND, const OPENASINFO*)`，Vista+，明确「Displays the Open With dialog box」（已核实）<https://learn.microsoft.com/en-us/windows/win32/api/shlobj_core/nf-shlobj_core-shopenwithdialog>。`OPENASINFO{pcszFile, pcszClass, oaifInFlags}`：`OAIF_EXEC`＝注册后立即执行；`OAIF_ALLOW_REGISTRATION`/`OAIF_FORCE_REGISTRATION`/`OAIF_HIDE_REGISTRATION` 在 Windows 10 起被忽略；一次只能一个文件（已核实）<https://learn.microsoft.com/en-us/windows/win32/api/shlobj_core/ns-shlobj_core-openasinfo>。
- `ShellExecuteEx` + `lpVerb="openas"` 同样会弹 Open With；Chromium 源码注释直接列出该 verb：`// Default ShellExecuteEx flags used with "openas", "explore", and default verbs.`（`ui/base/win/shell.cc`，已核实注释原文）<https://chromium.googlesource.com/chromium/src/+/main/ui/base/win/shell.cc>。该文件还说明这些调用使用 `SEE_MASK_NOASYNC`，且要求调用线程处于 STA（注释，已核实）。Chromium 具体调用 openas 的位置：未核实。
- 结论：优先 `SHOpenWithDialog`（有正式文档、支持 HWND 模态）；`openas` verb 仅作兼容/备选。两者都必须从 UI 线程/STA 调用并处理 `hwndParent`。

### 2.2 枚举「能打开某扩展名的应用」的官方 API
- `AssocQueryString`：查注册表关联字符串，`ASSOCSTR_EXECUTABLE` 返回可执行文件、`ASSOCSTR_FRIENDLYAPPNAME` 返回友好名、`ASSOCSTR_COMMAND` 返回命令行模板（已核实 ASSOCSTR 枚举与函数文档）<https://learn.microsoft.com/en-us/windows/win32/api/shlwapi/nf-shlwapi-assocquerystringa>。**只返回当前默认关联的一条**，不用于枚举候选。
- `IApplicationAssociationRegistration`：查询/设置默认程序；Windows 8 起只有 `QueryCurrentDefault` 受支持（已核实）<https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-iapplicationassociationregistration>。不能枚举候选。
- `IAssocHandler`（`SHAssocEnumHandlers` 返回的枚举项）代表「某扩展名的一个处理器」，可 `GetName/GetUIName/Invoke`，是 Windows 上最接近「枚举候选 app」的公开机制（页面已核实存在）<https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nn-shobjidl_core-iassochandler>；`SHAssocEnumHandlers` 的正确文档 URL 与 flag 语义：未核实。
- 注册表：`HKCU\...\FileExts\.ext\UserChoice`（默认，ProgID，带哈希校验）、`OpenWithProgids`、`HKCR\Applications` 可拼出候选；`App Paths` 只用于「按 exe 名启动」，不是文件关联来源（App Paths 官方文档本次未核实）。自行读注册表实现成本高于 `SHAssocEnumHandlers`，不建议首选。

### 2.3 .cmd/.bat 与进程 flags
- `.cmd/.bat` 不是可执行映像，必须经命令解释器：CreateProcess 文档原文「To run a batch file, you must start the command interpreter; set lpApplicationName to cmd.exe and set lpCommandLine to the following arguments: /c plus the name of the batch file.」（已核实）<https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-createprocessw>。用户把「打开方式」指向 .bat 时同样要 `cmd /c`（并注意引号/`cmd /s /c` 的转义，未核实细节）。
- `CREATE_NO_WINDOW` (0x08000000)：控制台程序无控制台窗口；对非控制台程序、或与 `CREATE_NEW_CONSOLE`/`DETACHED_PROCESS` 同用时被忽略（已核实）<https://learn.microsoft.com/en-us/windows/win32/procthread/process-creation-flags>。
- `CREATE_NEW_PROCESS_GROUP` (0x00000200)：新进程成为新进程组根，进程组用于 `GenerateConsoleCtrlEvent`（已核实同一文档）→ 防止编辑器的 Ctrl+C/关闭控制台事件波及子进程。
- 另有 `DETACHED_PROCESS`（无控制台；与 `CREATE_NEW_CONSOLE` 互斥，已核实文档措辞）。

## 3. Linux

### 3.1 xdg-open 与 gio open
- `xdg-open` 是 shell 脚本分派器：按 DE 尝试 `gio open`（GNOME3）、`kfmclient`/kioclient（KDE）、`dde-open`（deepin）、最后 `open_generic` 兜底（已核实 xdg-open 源码）<https://gitlab.freedesktop.org/xdg/xdg-utils/-/blob/master/scripts/xdg-open.in>。它没有「询问用户选 app」模式。
- `gio open`：GLib 的默认 app 打开（xdg-open 在 GNOME3 分支直接调用，已核实源码）；`gio launch <desktop-file> <file...>` 用于按 .desktop 启动、可传参（命令存在性/参数语义：未核实，以 gio(1) man 为准）。
- 结论：Linux 默认打开用 `xdg-open`（兼容面最广）或 `gio open`（GLib 环境）；两者都不能弹系统 app 选择器。

### 3.2 .desktop Exec 字段码与 mimeapps.list
- Desktop Entry Spec（1.5）：`Exec=` 字段码 `%f` 单个文件、`%F` 多个文件、`%u` 单个 URL、`%U` 多个 URL；`%i`/`%c`/`%k`/`%%` 等。字段码不能放在引号内（行为未定义）。规范正文 <https://specifications.freedesktop.org/desktop-entry-spec/latest/exec-variables.html>（已核实规范存在，取自 xdg-specs 的 `desktop-entry-spec.xml`）。实现时用 `%f`/`%u` 单文件，`%F`/`%U` 才传多文件。
- `mimeapps.list`：用户默认/增删关联，位置 `$XDG_CONFIG_HOME/mimeapps.list`、`$XDG_CONFIG_DIRS/mimeapps.list`，另有 `$XDG_CURRENT_DESKTOP-mimeapps.list`（DE 专属）；组为 `[Default Applications]`、`[Added Associations]`、`[Removed Associations]`；候选顺序算法见 spec（已核实规范页面存在）<https://specifications.freedesktop.org/mime-apps-spec/latest/file.html>。
- `.desktop` 的 `MimeType=` 声明它支持的类型，是「枚举候选 app」的数据源。

### 3.3 xdg-desktop-portal：Linux 唯一的系统级选 app
- `org.freedesktop.portal.OpenURI.OpenFile(parent_window, uri, options)`，options 含 `handle_token`、`writable`、`ask (b)`：**ask「Whether to ask the user to choose an app. If this is not passed, or false, the portal may use a default or pick the last choice.」且「This option was added in version 3 of this interface.」**（已核实；当前文档为接口 v5）<https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.OpenURI.html>。
- 版本要求：接口 v3 起；具体从哪个 xdg-desktop-portal 发行版开始：未核实。调用前应读 `version` property（文档已核实有 version 属性）。
- 实现路径：Rust 用 D-Bus 调 portal（`ashpd`/`zbus` 均可），backend 由 DE 决定，能弹出 DE 原生 chooser。

### 3.4 没有 portal 时的替代
- 自行实现 picker：GLib `GAppInfo.get_all_for_type()` 枚举该 MIME 的候选（文档已核实该函数存在）<https://docs.gtk.org/gio/iface.AppInfo.html>；或用 `g_app_info_get_recommended_for_type`/`get_fallback_for_type` 排序；mimeapps.list + .desktop `MimeType=` 手工解析作为不依赖 GLib 的兜底。
- GTK4 `GtkFileLauncher` 的 `always-ask`（Gtk 4.10+）是「系统/工具包层弹 app chooser」的参考实现：「Depending on system configuration, user preferences and available APIs, this may or may not show an app chooser dialog or launch the default application right away.」（已核实）<https://docs.gtk.org/gtk4/class.FileLauncher.html>；egui 不链 GTK，仅作参考。
- 结论：Linux 上「系统级选 app」只有 portal（接口 v3+）。无 portal 就只能自绘 picker，并自行按 mimeapps.list 排序。

## 4. detached 子进程
- Unix：`fork/exec` 后父进程不 `wait` 会留 zombie，直到父进程退出或 reap（wait(2) 语义）<https://man7.org/linux/man-pages/man2/wait.2.html>。常见方案：double-fork（孙进程由 init/reaper 收尸）或 `setsid(2)` 脱离会话/控制终端 <https://man7.org/linux/man-pages/man2/setsid.2.html>。Rust 侧最省事：`std::process::Command::spawn()` 后拿一个短生命周期线程 `wait()`；或对 `open`/`xdg-open` 这类秒退命令立即 wait，真正的 app 由桌面环境托管。`posix_spawn` 的 setsid flag 名称与 macOS/Glibc 版本：未核实。
- macOS：`open(1)` 语义是「像双击一样」，默认不等待（`-W` 才 wait）——即 app 由 LaunchServices 启动，`open` 进程很快退出，目标 app 不是编辑器子进程，不存在归编辑器收尸的问题；仍需 wait 掉 `open` 自身。<https://developer.apple.com/library/archive/documentation/Darwin/Reference/ManPages/man1/open.1.html>（本机 `man open` 已核实同样措辞：`-W Causes open to wait until the applications it opens ... have exited`）。
- Windows：GUI app 不存在 Unix 式父子生命周期绑定；编辑器退出不会终止已启动的 GUI 进程（除 job object / console Ctrl 事件场景，job object 的 `KILL_ON_JOB_CLOSE` 语义本次未核实）。用 `ShellExecuteEx` 时若置 `SEE_MASK_NOCLOSEPROCESS` 要 `CloseHandle`（细节本次未从文档核实）。控制台子进程要独立存活：`CREATE_NO_WINDOW`/`DETACHED_PROCESS` + `CREATE_NEW_PROCESS_GROUP`。

## 5. macOS GUI app 的 PATH 与 CLI 定位
- 结论：**Finder/Dock 启动的 app 的 PATH ≠ shell PATH**，不能假设 `/opt/homebrew/bin` 等在 PATH 里。
  - Apple launchd 源码：启动时若 `getenv("PATH")` 为 NULL 才 `setenv("PATH", _PATH_STDPATH, 1)`（`_PATH_STDPATH=/usr/bin:/bin:/usr/sbin:/sbin`）<https://github.com/apple-oss-distributions/launchd/blob/main/src/launchd.c>（已核实源码行 170-172）。
  - 本机实测：`launchctl print gui/501` 的 `environment` 只有 `SSH_AUTH_SOCK`，无 PATH；`launchctl getenv PATH` 输出为空（已实测，macOS 15.3.1）。即 GUI 进程通常没有 PATH 环境变量，`execvp` 落到系统默认路径。
  - `path_helper(8)`「should not be invoked directly. It is intended only for use by the shell profile」→ GUI app 不会执行它（本机 man 已核实）。
- 可靠找 CLI 的顺序：(1) 绝对路径已知目录探测：`/opt/homebrew/bin`、`/usr/local/bin`、`/opt/local/bin`、`~/.local/bin`、`~/.cargo/bin`、`/usr/bin`；(2) 读 `NSProcessInfo.environment["SHELL"]`，执行 `$SHELL -lc 'command -v <name>'` 拿登录 shell 的解析结果（login shell 会跑 `/etc/profile`→`path_helper`；这是 shell 约定，非 Apple API，标未核实其文档依据）；(3) 编辑器自带/内置 CLI：从可执行文件所在 bundle 的相对路径解析（`Contents/MacOS`、`Contents/Helpers`，Bundle 文档未核实），不要依赖 PATH。
- 兜底：UI 上允许用户手填/选择 CLI 绝对路径并持久化。

## 给实现的结论
- macOS：枚举用 `NSWorkspace.urlsForApplications(toOpen:)`（12+，需旧系统 fallback：`LSCopyApplicationURLsForURL`，未核实）；「默认/指定 app」用 `NSWorkspace.open` 或 `/usr/bin/open`；「每次询问」自绘 picker（数据来自枚举 API）。不要依赖 AppleScript/Finder 自动化。
- Windows：「每次询问」用 `SHOpenWithDialog`（STA/UI 线程）；「默认打开」用 `ShellExecuteEx` 默认 verb；「指定 app」用 `CreateProcess`（GUI app 直接 `app.exe file`，.bat/.cmd 走 `cmd /c`）；「枚举候选」用 `SHAssocEnumHandlers`/`IAssocHandler`（文档 URL 待补），`AssocQueryString` 只拿来显示默认项。
- Linux：「默认打开」`xdg-open`；「每次询问」portal `OpenFile(ask=true)`（接口 v3+，需探测 portal 可用性与版本）；无 portal 走自绘 picker + `GAppInfo.get_all_for_type`/mimeapps.list；启动指定 app 用 `.desktop` + `%f/%u` 展开或 GLib launch。
- detached：Unix 立即 reap 短命启动器、真 app 交给 DE；Windows GUI 无需 flag，console 子进程加 `CREATE_NO_WINDOW`/`CREATE_NEW_PROCESS_GROUP`；macOS 走 LaunchServices。

## 未核实清单（不要当依据）
- macOS 是否存在私有方式弹系统「打开方式」面板；`openas` verb 在 Chromium 的具体调用点。
- `SHAssocEnumHandlers` 官方文档 URL 与 flags；App Paths 官方文档；job object 关闭杀进程细节。
- xdg-open DE 探测的逐行实现（`XDG_CURRENT_DESKTOP` 判据）；`gio launch` 的一手 man 依据；portal `ask` 对应的第一个 xdg-desktop-portal 发行版；`posix_spawn` setsid flag 版本。
- macOS bundle 内 CLI 的 Apple 官方目录约定（Bundle Programming Guide 未逐页核实）；`$SHELL -lc` 定位 CLI 的官方依据。
