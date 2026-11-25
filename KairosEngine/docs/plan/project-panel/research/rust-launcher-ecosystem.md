# Rust 启动器 / 文件选择器 / 应用枚举生态调研（事实版）

> **用途**：为 `docs/plan/project-panel/README.md` §2.14 External Tools 提供 crate 选型事实。
> **日期**：2026-11-25。**只查一手来源**：crates.io API、crate 发布源码 tarball（`static.crates.io`，本机解包核对）、docs.rs、Microsoft Learn、Apple Developer 文档 JSON、freedesktop 规范。
> **口径**：`recent_downloads` 为 crates.io 近 90 天；版本/日期取 crates.io `/versions` 最新非 yanked。标「未核实」= 未从一手来源确认。**未修改仓库代码、未 cargo build**。

## 0. 决策摘要

1. **不存在单一 crate 同时覆盖 launch + 枚举 + picker**。三者必须组合：launch 用 `open`（默认程序）+ 自写 `Command` argv（指定程序）；枚举按平台用系统 API（Windows `SHAssocEnumHandlers` / macOS `NSWorkspace.urlsForApplications` / Linux 解析 `.desktop`）；picker 用 `rfd` 或 `native-dialog`。Tauri 的 `tauri-plugin-opener` 只是 `open` 的薄封装且强绑 Tauri。
2. **默认程序打开：保留 `open` 合理**（三平台、下载量最高、MIT、MSRV 1.62）。但其平台实现与直觉不同：macOS 走 `/usr/bin/open`；Linux 按 `xdg-open → gio open → gnome-open → kde-open6/5/kde-open` 顺序试；**Windows 默认走 PowerShell 脚本 + `explorer.exe` 兜底，不是 ShellExecuteW**（仅启用 `shellexecute-on-windows` feature 才用 `ShellExecuteExW`）。
3. **`open::with` 不足以承担「指定程序」**：macOS = `open -a <app> --`（支持 .app 名/bundle 路径，不认 CLI 可执行文件）；Windows/Linux = `Command::new(app).arg(path)`（Windows 裸名只查 `App Paths` 注册表；不处理 `.cmd/.bat` 的 PATHEXT/cmd 包装，也不认 Linux `.desktop` id）。设计 §2.14.5 的 `ProgramSpec` 直接 `Command` argv 是对的方向，不要用 `open::with` 替代。
4. **picker：`rfd` 优于 `native-dialog`**（若允许换）。`rfd` 0.18 Linux 默认 xdg-desktop-portal（无需 GTK 开发库、无 zenity 硬依赖）、macOS/Windows 原生、有 `AsyncFileDialog`；`native-dialog` 0.9.7 Linux **运行期要求 zenity/kdialog/yad 外部二进制**，否则 `MissingDep`——这是 Linux 上的硬缺陷。二者 macOS 都要求主线程（内部 `dispatch2::run_on_main`），同步 API 会阻塞调用线程。注：`native-dialog` 目前是 `kairos_editor/Cargo.toml:47` 的直接依赖，lock 解析为 0.9.7。
5. **SystemPicker（每次询问）**：Windows 有正式 API `SHOpenWithDialog` + `OPENASINFO{OAIF_EXEC}`（设计里的 `rundll32 shell32.dll,OpenAs_RunDLL` 未找到一手文档，**未核实**，建议换正式 API）；macOS **没有公开的「系统打开方式」弹窗 API**，只能自绘；Linux **有标准路径**——xdg-desktop-portal `OpenURI.OpenFile` 的 `ask=true`（规范原文 “Whether to ask the user to choose an app”，接口 v3 引入），但依赖 portal 后端（GNOME/KDE 有实现；wlroots 系是否实现 OpenURI 未核实），**需要在目标发行版实测，未核实**。设计 P3「先做 Windows、macOS/Linux 回退 SystemDefault」在 macOS 成立，在 Linux 偏保守。
6. **枚举**：Windows（`windows` 0.62.2 已封装 `SHAssocEnumHandlers`/`IAssocHandler`，按扩展名）、macOS 12+（`objc2-app-kit` 0.3.2 已封装 `NSWorkspace.URLsForApplicationsToOpenURL`/`...ToOpenContentType`）都有现成类型安全封装；Linux `gio` crate 有 `AppInfo::all_for_type` 但会引入 glib 系统库（项目 Cargo.lock 目前无任何 glib/gio），纯 Rust 备选是 `freedesktop-desktop-entry` + `xdg-mime`。v1 项目已有自己的 IDE 嗅探，枚举可延后。
7. **分离式启动**：`std::process::Command::spawn` 直接丢弃 `Child` 在 Unix 会留僵尸（直到父进程退出），Windows 控制台子进程会闪窗口。`open::that_detached` 已实现 Unix double-fork + `setsid` 并回收中间子进程、Windows `CREATE_NEW_PROCESS_GROUP|CREATE_NO_WINDOW`；5.4.5 又加了「立即失败观察」（最多 250ms/候选）。`process-wrap`/`command-group` 解决的是进程组/JobObject 监管与 kill，**不提供 detach**；crates.io 的 `detach` 是无关库（Holochain 数据结构）。

## 1. launch crate 对比

| crate | 最新（发布日期） | recent 90d | 许可 / MSRV | 默认打开实现（三平台） | 指定程序（with 系列） | detached | 结论 |
|---|---|---|---|---|---|---|---|
| `open` | 5.4.5（2026-10-22） | 26.73M | MIT / 1.62 | Win: PowerShell+explorer；mac: `/usr/bin/open`；Linux: xdg-open→gio→gnome-open→kde-open* | `with`/`with_command`/`with_detached`（语义见 §0.3） | ✅ `that_detached`/`with_detached`/`that_in_background`；5.4.5 加 `that_detached_with_timeout` | **推荐**（默认程序） |
| `opener` | 0.9.0（2026-09-29） | 12.23M | MIT/Apache / 1.77 | Win: `ShellExecuteW`；mac: `/usr/bin/open`；Linux: 系统 xdg-open，缺失时用内嵌脚本 | ❌ 完全没有 with（只有默认打开 + `reveal` feature + `open_browser`） | 隐式：Unix spawn 后开线程 wait 回收；mac 等 `open` 退出 | 可用（只要默认打开时） |
| `tauri-plugin-opener` | 2.7.3（2026-11-10） | 8.65M | Apache/MIT / 1.90 | 依赖 `open 5` + `shellexecute-on-windows`，直接转调 `open::with_detached`/`that_detached` | 有（透传 `open`） | 透传 `open` | 不适用（强依赖 tauri 2.12，egui app 无法单独用） |
| `open_with` | 0.1.2（2023-07-18） | 562 | Apache-2.0 / — | 不是默认打开：Win `ShellExecuteExA` verb=`openas`；Linux portal `OpenFile(ask=true)`；mac AppleScript/Finder 自动化 | 就是「系统打开方式弹窗」本身 | 否（Win 内部线程 join，错误恒为 Ok） | 可参考、不建议依赖（2023 后无维护，mac 需自动化权限） |
| `webbrowser` | 1.2.7（2026-11-11） | 20.99M | MIT/Apache / 1.85 | 只用浏览器；官方承诺即使本地文件也走浏览器 | ❌ | 部分 | 不适用（打开 IDE 语义相反） |
| `files` | 2.2.3（2021-05-30） | 143 | MIT | 与文件打开无关（名义是 CDN origin server） | — | — | 同名误导，忽略 |

`open` 5.4.4（项目锁定版）与 5.4.5 差异（来源：5.4.5 `changelog.md`）：5.4.4 的 `that_detached` 在 spawn 成功后立即返回、不检测启动器立刻失败；5.4.5 改为最多观察 250ms 并在失败时回退下一个候选，新增 `that_detached_with_timeout`，Linux 回退链补 `kde-open6/5`。**建议升级到 5.4.5**，否则 `SystemDefault` 的失败只覆盖 spawn 层。

## 2. 应用枚举（按文件类型列出可打开应用）

| 平台 | 系统 API（一手来源） | Rust 现成封装 | 备注 |
|---|---|---|---|
| Windows | `SHAssocEnumHandlers(pszExtra=扩展名, ASSOC_FILTER_RECOMMENDED/NONE) → IEnumAssocHandlers → IAssocHandler{GetName,GetUIName,GetIconLocation,Invoke,IsRecommended}`（MS Learn；Vista+） | ✅ `windows 0.62.2`：`Win32::UI::Shell::{SHAssocEnumHandlers, IEnumAssocHandlers, IAssocHandler, ASSOC_FILTER*}`（已核对 crates.io 源码 tarball） | 只接受扩展名，不接受完整路径；无扩展名文件需另查注册表（未深挖） |
| macOS | `NSWorkspace.urlsForApplications(toOpen:)`（macOS 12+，返回所有可打开该 URL/UTType 的 app；`URLForApplication(toOpen:)` 只返回默认） | ✅ `objc2-app-kit 0.3.2`：`URLsForApplicationsToOpenURL` / `URLsForApplicationsToOpenContentType`（需直接依赖该 crate；项目已通过 native-dialog 间接锁 0.3.2，可直接提为直接依赖） | 旧 crate `launch-services 0.0.2` 也包了 `LSCopyApplicationURLsForURL`，但依赖 core-foundation 0.6、近年下载 ~74，不建议 |
| Linux | GLib/GIO `g_app_info_get_all_for_type` / `_recommended_for_type`（MIME type，先由扩展名映射） | ⚠️ `gio 0.22.11` 有 `AppInfo::all_for_type/recommended_for_type/default_for_type`，但 gtk-rs 需要系统 glib 开发库（项目目前无 glib 依赖）。纯 Rust 备选：`freedesktop-desktop-entry 0.8.4`（扫描 `$XDG_DATA_DIRS/applications/*.desktop`，读 `MimeType`/`Exec`/`TryExec`/`Hidden`/`NoDisplay`）+ `xdg-mime 0.4.0`（扩展名→MIME） | 还需处理 `Exec` 字段码（%f/%F/%u/%U）与 `.desktop` 去重/隐藏 |

**跨平台枚举 crate：没有**。`path-opener 0.5.1` 是「硬编码应用清单 + 启动器」（recent 377），不是 OS handler 数据库；`open_with` 是弹窗不是枚举。

## 3. 原生文件选择器

| crate | 最新（日期） | recent | 许可/MSRV | Linux 后端 | macOS | Windows | 异步 | 结论 |
|---|---|---|---|---|---|---|---|---|
| `rfd` | 0.18.0（2026-11-07） | 21.69M | MIT / 1.92 | 默认 `xdg-portal`（libdbus，缺失时 zenity；无需 GTK 开发库）；可选 `gtk3`/`gtk4` | objc2 `NSOpenPanel`，`dispatch2::run_on_main`；文档：推荐主线程 spawn、别的线程 await；非窗口化 app 无法真正 async | `IFileDialog`(COM) | ✅ `AsyncFileDialog` + 同步 `FileDialog` | **推荐**（Linux 依赖最干净） |
| `native-dialog` | 0.9.7（2026-05-30） | 213k | MIT / 1.85（edition 2024） | **外部进程**：按 DE 选 kdialog/zenity/yad，缺失即 `MissingDep` 错 | objc2-app-kit 0.3.2，`run_on_main` + NSApplication modal | `wfd`(IFileDialog)；`async` 的 `spawn()` 实际仍同步 | ⚠️ 仅 `async` feature；Windows 无真异步 | 已在 lock、可直接用，但 Linux 运行时依赖外部二进制 |
| `tinyfiledialogs` | 3.9.1（2022-03-27） | 561k | zlib-acknowledgement / — | 绑旧 C 库，Linux 用 zenity/kdialog/yad/xmessage 等 | 原生 | 原生 | ❌ | 不推荐（5 年未更新） |
| `egui-file-dialog` | 0.16.0（2026-11-09） | 146k | MIT / — | 纯 egui 自绘（非系统对话框） | 同左 | 同左 | 事件驱动 | 0.16 依赖 **egui 0.37**，与项目 egui 0.35 不兼容；兼容线是 0.14.0/0.14.1（`egui ^0.35`，0.14.1 于 2026-06-28） |

**对「编辑器内 Browse 选程序」的结论**：`native-dialog`（P2 已拍板）可用，Windows/macOS 行为正确；**Linux 必须先探测 zenity/kdialog/yad**，否则错误要能显示到面板（其错误类型是 `MissingDep`）。若接受换 crate，`rfd` 0.18 在 Linux 更稳且提供 async，但 0.18 MSRV 1.92（项目 rustc 1.97.1，满足）。两者在 macOS 都由库内部 dispatch 到主线程，**同步 API 会阻塞调用线程**；不要在 egui `update` 里直接同步调用，否则界面冻结（对话框自身有事件循环，可接受但需一次 repaint）。

## 4. 系统「打开方式」弹窗（SystemPicker）

- **Windows**：`SHOpenWithDialog(HWND, const OPENASINFO*)`，`OPENASINFO{pcszFile, pcszClass, oaifInFlags}`，`OAIF_EXEC=0x4` 选完即打开（MS Learn）。注意 Win10 起 `OAIF_ALLOW_REGISTRATION/OAIF_FORCE_REGISTRATION/OAIF_HIDE_REGISTRATION` 被忽略，只能选一个文件、不能改默认关联。`windows 0.62.2` 已有类型安全封装（`SHOpenWithDialog`/`OPENASINFO`/`OAIF_*`）。设计现写的 `rundll32 shell32.dll,OpenAs_RunDLL` 无一手文档，建议替换。
- **macOS**：**没有公开 API 弹出系统「打开方式」选择器**（NSWorkspace 只提供「列 app / 用指定 app 打开」）。唯一现成跨平台实现 `open_with` 用 AppleScript 驱动 Finder：抓 Finder 菜单 `Open With` 子项 → `choose from list` → `open selection using`；README 自述「近版本 macOS 需要提权（自动化权限）、偶尔不可靠」。结论：**必须自绘**（用 `urlsForApplications(toOpen:)` 拿列表 + 自己菜单）。
- **Linux**：xdg-desktop-portal `org.freedesktop.portal.OpenURI.OpenFile` 支持 `ask (b)`：「Whether to ask the user to choose an app」，接口 v3 引入（规范页原文）。`open_with` 0.1.2 就是这样实现 `open_with`。限制：需要 portal 运行且后端实现 OpenURI（GNOME/KDE 有；wlroots 系不实现），实际弹窗形态由后端决定，**未在目标发行版核实**。设计 P3 把 Linux 一并归为「无等价入口」不够准确，建议保留后续接入点。

## 5. 分离式启动子进程

- `std::process::Command`：Unix 丢弃 `Child` 不 `wait` 会留僵尸（直到本进程退出才被 init 收尸；`open`/`opener` 源码注释都点名此坑）；Windows 默认不能直接启动 `.cmd/.bat`（需 `cmd /C`），控制台子进程不带 `CREATE_NO_WINDOW` 会闪窗；父进程退出后子进程默认存活（Unix 被 reparent）。
- `open::that_detached`（已核对源码）：Unix `pre_exec` 里 `fork()`+`setsid()`，父进程只等中间子进程退出 → 目标进程被 orphan 且无僵尸；Windows `spawn` + `CREATE_NEW_PROCESS_GROUP|CREATE_NO_WINDOW`；macOS 走 `open(1)`（其自身立即退出）。
- `process-wrap 11.0.0`（2026-11-24，Apache/MIT，MSRV 1.88）：`ProcessGroup`/`ProcessSession`/`JobObject`/`CreationFlags`/`KillOnDrop`/`PropagateThreadDeath`，**没有 detach 包装**，定位是「监管子进程 + 整组 kill」；`command-group 5.0.1` 是其前身（2023-11-18）。
- `detach 0.0.42`（2020-03-10）：**不是**进程 detach，是 Holochain 的「分离/重挂成员」helper；`daemonize 0.5.0`、`fork 0.12.0` 是把**当前进程**变成 daemon，不适用于「启动查看器后编辑器继续运行」。
- **本项目 launch 场景推荐**：`SystemDefault` 用 `open::that_detached`（建议 5.4.5）；`Program(spec)` 用 `Command` + 显式 argv（Unix 用 `pre_exec(setsid)` 或双 fork 防僵尸；Windows 加 `CREATE_NO_WINDOW`，`.cmd/.bat` 用 `cmd /C`）；不要引入 `process-wrap`（会引诱做 kill-on-drop，与「打开器必须比编辑器活得久」相反）。

## 6. 对本项目 §2.14 的具体建议（与已拍板项的差异）

1. **维持**：`open` 用于 `SystemDefault`；`ProgramSpec` 用 argv 直传；Browse 用系统对话框；设置存 `Library/`。
2. **升级** `open` 5.4.4 → 5.4.5（失败语义）；不要用 `open::with` 实现 `ProgramSpec`。
3. **P3 修正建议**：Windows 改用 `SHOpenWithDialog`（非 rundll32）；macOS 回退 `SystemDefault` + 自绘列表（枚举 API 已可用）；Linux 可作为后续项接 portal `OpenFile(ask=true)`。
4. **P2 风险登记**：`native-dialog` 在 Linux 依赖 zenity/kdialog/yad——需要运行时探测与可见错误；若要「零外部依赖」，换 `rfd` 0.18（代价：MSRV 1.92、lock 变更）。
5. **枚举**：v1 不需要；将来 Windows/macOS 各自 30~80 行封装即可，Linux 用纯 Rust `.desktop` 解析优先，避免 `gio` 的 glib 构建依赖。

## 7. 来源

- crates.io API（元数据/版本/许可/MSRV/下载量）：<https://crates.io/api/v1/crates/open>（同理替换 crate/版本名：`opener`、`open_with`、`tauri-plugin-opener`、`webbrowser`、`files`、`rfd`、`native-dialog`、`tinyfiledialogs`、`egui-file-dialog`、`process-wrap`、`command-group`、`detach`、`daemonize`、`fork`、`gio`、`freedesktop-desktop-entry`、`xdg-mime`、`launch-services`、`core-services`、`objc2-app-kit`、`windows`、`path-opener`）
- `open` 源码（5.4.5 + 5.4.4，`static.crates.io` tarball）：`src/lib.rs`、`src/unix.rs`、`src/macos.rs`、`src/windows.rs`、`changelog.md`；<https://docs.rs/open/5.4.5/open/>、<https://github.com/Byron/open-rs>
- `opener` 源码：<https://github.com/Seeker14491/opener>；`tauri-plugin-opener` 源码 `src/open.rs`：<https://github.com/tauri-apps/plugins-workspace>
- `rfd` 源码/文档：<https://github.com/PolyMeilex/rfd>、<https://docs.rs/rfd/0.18.0/rfd/>；`native-dialog`：<https://github.com/balthild/native-dialog-rs>、<https://docs.rs/native-dialog/0.9.7/native_dialog/>
- Windows：<https://learn.microsoft.com/en-us/windows/win32/api/shlobj_core/nf-shlobj_core-shopenwithdialog>、<https://learn.microsoft.com/en-us/windows/win32/api/shlobj_core/ns-shlobj_core-openasinfo>、<https://learn.microsoft.com/en-us/windows/win32/api/shobjidl_core/nf-shobjidl_core-shassocenumhandlers>；`windows` crate 文档 <https://microsoft.github.io/windows-docs-rs/doc/windows/Win32/UI/Shell/fn.SHAssocEnumHandlers.html>
- macOS：`urlsForApplications(toOpen:)` <https://developer.apple.com/documentation/appkit/nsworkspace/urls(forapplications:)>（文档 JSON：`https://developer.apple.com/tutorials/data/documentation/appkit/nsworkspace/urlsforapplications(toopen:)-ualk.json`）；`objc2-app-kit` <https://docs.rs/objc2-app-kit/0.3.2/objc2_app_kit/struct.NSWorkspace.html>
- Linux：xdg-desktop-portal OpenURI <https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.OpenURI.html>；GIO AppInfo <https://docs.gtk.org/gio/iface.AppInfo.html>；Desktop Entry 规范 <https://specifications.freedesktop.org/desktop-entry-spec/latest/>
- `open_with` 源码（0.1.2 tarball）：`src/lib_windows.rs`、`src/lib_linux.rs`、`src/lib_macos/payloads.rs`；<https://github.com/longmathemagician/open_with>

> **未核实清单**：`rundll32 shell32.dll,OpenAs_RunDLL` 的官方文档；AppleScript `choose application` 是否按文件类型过滤（本次未查，`open_with` 未用它）；portal `ask` 在 GNOME/KDE 后端的实际弹窗形态与目标发行版可用性；`open` 在 Windows 对 `.cmd` 裸名的实际报错文本（由源码 `Command::new` 推断）；`launch-services 0.0.2` 的发布日期。