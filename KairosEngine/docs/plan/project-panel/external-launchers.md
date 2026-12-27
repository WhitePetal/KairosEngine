# External Launchers（跨平台修订）

> **状态**：2026-11-25 需求 + 2026-11-25 跨平台修订，用户已拍板（见 §1）。
> **取代**：本文取代 `README.md` §2.14 中与平台相关的实现细节（§2.14.4–§2.14.7）、§2.14.9 的 P1–P3，以及 M5a / M5b 的交付清单；§2.14 的问题分析、默认表与风险清单仍然有效。
> **调研依据**：[rust-launcher-ecosystem.md](./research/rust-launcher-ecosystem.md)、[platform-launch-capabilities.md](./research/platform-launch-capabilities.md)。

> **2026-12-24 晚，四组 Sniffed + 可安装软件（已落地）**：检测区改为 **Script Editor** / **3D Editor** / **Image Editor** / **Audio Editor**；
> Image 与 Audio Source 通过 `#[file_family(open = sniffed(...))]` 参与 Sniffed；新增 Zed/Blender/Krita/Audacity 可安装目录与官方下载安装流程。
> 详见 §15；§5.2、§8 的旧两组/默认描述以 §15 为准。
>
> **2026-12-24 UI 调整（已落地）**：检测区按应用类别分成 **Detected Script Editor** 与 **Detected 3D Editor**（Blender / 3ds Max / Maya）。
> 两个区各有一个 `Default for Sniffed` 下拉（设置 `default_script_editor` / `default_art_editor`；未选择时直接显示并使用该类第一个已检测的软件，不提供
> 「First detected」项）。脚本类 `Sniffed`（Script / Shader / Document / Toml）走前者，`.glb`（model）走后者并同样显示 `Sniffed` Source。
> 检测到的应用与 Open with 的文件族行都带图标（应用图标由 host 经系统 API 提取，文件族图标复用 Project 的 `type_icon_root`）；
> Open with 的行菜单把检测到的应用收进 `Script Editor` / `3D Editor` 二级菜单。底部 `N detected application(s)` 计数行移除，
> 仅在错误/缺失程序时才画问题条；Status 改为矢量对勾 + 悬停说明。
>
> **2026-12-24 Project 右键菜单补充（已拍板并落地）**：Project 的行菜单顶部新增 `Open` 与 `Open With ▸`，把
> External Launchers 的生效打开方式带进一次性右键入口。详见 §14。
>
> **2026-12-24 追补（已落地）**：`.audio` 是 Kairos 的序列化资产，改成 `Internal`，只有 `.ogg` / `.wav`
> 音源走 Audio Editor；`.glb` 的 source family 声明为导入意图，Blender 通过 glTF importer 打开；
> 下载进度条抽成共享的 `ProgressBar` widget。详见 §16。
>
> **2026-12-24 晚，焦点与刷新（已落地）**：macOS `.app` 从 `open(1)` 改为进程内 `NSWorkspace`，
> 由 active App 做协作式激活；External Launchers 每次重新可见 / 窗口重新激活自动 Detect。详见 §17。
>
> **2026-12-24 二轮追补（已落地）**：`NSWorkspace` 启动回调里补一次显式
> `yieldActivation` → `activate`；家族显示名按 `_` 分词；同 id 的 `project_asset`
> 可省略 `asset_type`。详见 §17.1、§17.3。
>
> **2026-12-27 Windows 自定义安装位置（已落地）**：检测器在默认目录与 `PATH` 之间读取 Windows Uninstall 注册表项的
> `InstallLocation`，安装到其他盘符/自定义目录的 Blender、Krita、Zed 等也能被嗅探；独立安装优先于 Steam 托管副本，
> 同类的多个版本取最新。详见 §18。
>
> **2026-12-27 Windows 图标（已落地）**：修复并发提取时 shell 图标调用失败、导致检测到的应用一直显示占位字母的问题；
> 同时清掉非 macOS 构建里 `install.rs` 的 dead-code 警告。详见 §19。
>
> **2026-12-27 Windows 一键下载安装（已落地）**：Zed / Blender / Krita / Audacity 的 `Install…` 在 Windows 上可用：
> 现查各家官方 Windows 产物与官方 SHA-256、静默安装（Inno / WiX MSI / NSIS）、按应用提权（UAC）、按厂商布局记录安装后的
> 可执行文件并自动重新 Detect。详见 §20。
>
> **2026-12-27 安装路径栏（已落地）**：安装设置弹窗的 `Install to` 改为一条深色内凹路径栏，`Choose…` 内嵌在栏的右端；
> 长路径单行省略号截断、悬停显示完整路径。详见 §15.3、§20.1。
>
> **2026-12-27 自定义安装目录语义（已落地）**：`Choose…` 选择的是存放应用自身文件夹的目录；Windows 在所选目录下创建
> 厂商安装文件夹（Zed → `Zed`、Blender → `Blender Foundation\Blender`、Krita → `Krita (x64)`、Audacity → `Audacity 4`），
> 安装器的根目录（`INSTALL_ROOT` / `/DIR=` / `/D=`）指向该子文件夹。详见 §20.1。

## 1. 需求与已拍板项

**需求原文**（2026-11-25）：

> 我们现在一些类型文件有默认的启动方式(通过嗅探的方式), 还有一些则会调系统弹窗来选启动方式。我想要有一个 Panel，专门来记录和设置这些文件的启动应用，就像 Unity/Tuanjie 的 External Tools。这个 Panel 的打开路径就是 Edit -> External Tools。

**跨平台修订拍板**（2026-11-25 用户确认）：

| # | 问题 | 决定 |
|---|---|---|
| L1 | 面板命名 | **External Launchers**（不再是 External Tools） |
| L2 | 数据模型 | **按文件族一行**：每个 `FileType` 一行 + 「Other files」一行，行内直接是打开目标（System default / Ask / 自定义程序）；不做 Launcher 库 |
| L3 | 设置归属 | **用户级、跨工程共享**（每台机器一份，不进 git） |
| L4 | Ask every time | **三平台统一自绘选择器**（编辑器内小窗），不依赖系统「打开方式」弹窗 |
| L5 | 应用发现 | **默认嗅探 + 用户覆盖**：用户修改后持久化；配置的程序丢失时**嗅探兜底**（并显示警告） |
| L6 | Browse 实现 | **`rfd 0.18`**（替代原 P2 的 `native-dialog`） |
| L7 | 平台顺序 | macOS 先做完做好；Windows 代码同期实现，用户之后在 Windows 上实测；Linux 代码实现但暂不实机验证 |

原 P1（每工程 `Library/`）、P2（`native-dialog`）、P3（系统选择器先做 Windows）全部作废；原「配置路径缺失时拒绝打开、不换应用」改为 L5 的可见兜底（见 §5.3）。

## 2. 命名与归属

| 东西 | 名字 |
|---|---|
| 面板标题 / Edit 菜单项 | `External Launchers` |
| PanelId | `external_launchers` |
| core 模块 | `kairos_editor_core/src/external_launchers.rs` |
| app 模块 | `kairos_editor_app/src/external_launchers/` |
| component 模块 | `kairos_editor_component/src/panels/external_launchers.rs` + `external_launchers/{ask,style}.rs` |
| 皮肤 / 文件 | `ExternalLaunchersPanelStyle` / `Preferences/Styles/ExternalLaunchersPanel.ron` |
| 设置文件 | 用户级 `external_launchers.toml`（路径见 §4） |

## 3. 目标行为（v1）

1. `Edit ▸ External Launchers` 打开面板（普通 `Panel`，随 M4 布局持久化；无 dock tab 时浮窗）。
2. 面板顶部是「Detected applications」只读列表 + `Detect` / `Detecting…`；检测在工作线程，不阻塞 UI。
3. 面板主体按文件族一行：类型图标/名称/扩展名、当前生效的打开方式、来源徽标（`用户设置` / `嗅探` / `类型默认` / `兜底`）、状态（`✓` / `⚠`）。末尾一行「Other files」（未知类型）。
4. 行内菜单：检测到的每个应用、`System default`、`Ask every time`、`Choose program…`、`Follow default`（有用户覆盖时）。选择立即生效并持久化，不需要 Apply。
5. 自定义程序可编辑参数：**每个 argv 元素一行**，`$FILE` 替换为该文件绝对路径；不含 `$FILE` 时把文件路径追加为最后一个参数。`.app` bundle 目标不显示参数编辑（v1 限制）。
6. 双击文件时按 §5.2 解析：用户覆盖 → 嗅探 → 类型默认；`Ask` 目标弹编辑器内选择器；失败必须可见，不静默换别的应用（唯一例外是 L5 的「配置程序丢失 → 嗅探兜底」，且必须显示警告）。
7. `Reset all` 有确认弹窗；单行 `Follow default` 不需要确认。
8. 面板只读 `EditorState`，写动作；关闭重开/重启后从用户级设置文件恢复。

## 4. 设置文件（用户级）

| 平台 | 路径 |
|---|---|
| macOS | `$HOME/Library/Application Support/Kairos/external_launchers.toml` |
| Windows | `%LOCALAPPDATA%\Kairos\external_launchers.toml`（缺失回退 `%APPDATA%`） |
| Linux | `$XDG_CONFIG_HOME/kairos/external_launchers.toml`，否则 `$HOME/.config/kairos/external_launchers.toml` |

```toml
# External Launchers written by Kairos. Machine-specific; delete to reset.
version = 1

[open.script]
kind = "program"
label = "Cursor"
path = "/Applications/Cursor.app"
args = []

[open.texture]
kind = "system_default"

[open."*"]
kind = "ask"
```

- DTO 只在 app（core 无 serde）；key 落盘为 `FileType::id` 或 `"*"`；`kind = "program" | "system_default" | "ask"`。
- 原子写（tmp + rename）、64KB 上限、坏文件/未知版本 → 默认设置 + `warn`，不阻塞编辑器。
- 写时机：设置变化后 500ms 去抖（参数输入不会逐键写盘）；`Layer::on_exit` flush；写失败进面板错误行 + `warn`，内存设置继续生效。
- 设置文件在用户目录，不在项目里；panel/watcher 不监听它。删掉文件 = 回到默认 + 嗅探。

## 5. 数据模型与解析（core）

### 5.1 类型

```rust
// kairos_editor_core/src/project/file_type.rs（FileType 增加字段）
pub struct FileType { /* id / label / extensions / icon / companion / thumbnail / delete_confirm */
    pub open: OpenDefault,
}
pub enum OpenDefault {
    Sniffed { kind: DetectedAppKind, fallback: OpenFallback }, // 见 §15
    System(OpenFallback),
    Internal(InternalOpen),
}
pub enum OpenFallback { SystemDefault, Ask }
pub enum InternalOpen { Inspector, Preview } // v1 无类型使用，留给后续

// kairos_editor_core/src/external_launchers.rs
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum LauncherKey { Type(&'static str), Unknown }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LauncherTarget { SystemDefault, Ask, Program(LauncherProgram) }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LauncherProgram {
    pub label: String,
    pub path: PathBuf,       // 绝对路径优先；也接受 PATH 中的命令名
    pub args: Vec<String>,   // 每项一个 argv；"$FILE" 替换为文件绝对路径
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DetectedApp { pub id: &'static str, pub label: &'static str, pub program: LauncherProgram }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LauncherSource { User, Sniffed, TypeDefault, Fallback, Internal }

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedTarget { Program(LauncherProgram), SystemDefault, Ask, Internal(InternalOpen) }

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EffectiveLauncher {
    pub key: LauncherKey,
    pub target: ResolvedTarget,
    pub source: LauncherSource,
    pub warning: Option<String>,   // 配置程序缺失时的可见警告
}

pub struct LauncherSettings {
    pub overrides: BTreeMap<LauncherKey, LauncherTarget>,
    pub default_editors: BTreeMap<DetectedAppKind, String>, // §15
    pub installed_apps: BTreeMap<String, PathBuf>,           // §15
}

pub struct ExternalLaunchersState {
    pub settings: LauncherSettings,
    pub detected: Vec<DetectedApp>,
    pub detection: DetectionState,          // Idle / Running / Failed(String)
    pub missing: BTreeMap<LauncherKey, String>, // 启动时校验出的缺失程序
    pub pending_ask: Option<PendingAsk>,
    pub error: Option<String>,
}
pub struct PendingAsk { pub key: LauncherKey, pub path: RelPath }
```

### 5.2 默认表

| 类型 | `OpenDefault` |
|---|---|
| script (.rs)、shader (.wgsl)、document (.md)、toml (.toml) | `Sniffed { ScriptEditor, Ask }` |
| model (.glb) | `Sniffed { ArtEditor, Ask }` |
| texture (.png) | `Sniffed { ImageEditor, SystemDefault }`（2026-12-24，§15） |
| audio (.audio) | `Internal(Inspector)`（2026-12-24，§16） |
| audio_source (.ogg .wav) | `Sniffed { AudioEditor, SystemDefault }`（2026-12-24，§15） |
| mesh、material | `System(SystemDefault)` |
| font | `System(SystemDefault)` |
| companion (.meta) | 不显示、不参与解析 |
| 未知类型 | `Ask`（固定默认） |

### 5.3 解析优先级（纯函数 `effective_launcher()`）

| # | 条件 | 结果 | source |
|---|---|---|---|
| 1 | 有用户覆盖 `Program`，且路径存在 | 该程序 | `User` |
| 2 | 有用户覆盖 `Program`，但路径缺失 | 按 3–5 解析默认目标，并置 `warning` | `Fallback` |
| 3 | 有用户覆盖 `SystemDefault` / `Ask` | 覆盖值 | `User` |
| 4 | 无覆盖，`Sniffed` 且检测到应用 | 检测列表第一个 | `Sniffed` |
| 5 | 无覆盖，`Sniffed` 但未检测到 | `OpenFallback` | `TypeDefault` |
| 6 | 无覆盖，`System(..)` | 表中的 fallback | `TypeDefault` |
| 7 | 未知类型 | `Ask` | `TypeDefault` |

- 存在性检查是 app 的 IO：启动时校验一次，随 `Loaded` 把 `missing` 交给 core；`Detect` 之后 app 再校验一次并送 `Validated`。core 不读盘，`effective_launcher` 只看 `missing` 集合。
- 启动时才发现路径失效（例如编辑器运行期间应用被卸载）：spawn 失败 → 可见错误，不自动换应用（下一次 Detect / 重启才进入兜底）。
- 用户配置保留，不因缺失被删除；应用装回来即恢复。

### 5.4 打开链路

1. Project 面板双击/Enter → `ProjectAction::OpenRequested { path }`。
2. project reducer 调 `foreign_launcher`：`target = Program | SystemDefault` → `Effect::Project(ProjectEffect::Open { root, path, target, intent })`（`intent` 见 §16）；`Ask` → 写 `pending_ask`，不发 effect；`Internal` → 可见错误（v1 无内部视图）。
3. 选择器里用户点选 → `ExternalLaunchersAction::AskResolved { target }` → reducer 发 `ProjectEffect::Open` 并清 `pending_ask`；`AskBrowseCompleted { program }` 直接发 Open；`AskCancelled` 清状态。
4. app 执行 Open：失败 → `ProjectAction::Failed` + `ExternalLaunchersAction::LaunchFailed`。

## 6. 协议

```rust
pub enum ExternalLaunchersAction {
    Loaded { settings: LauncherSettings, missing: BTreeMap<LauncherKey, String> },
    Detected { apps: Vec<DetectedApp> },
    DetectionFailed { message: String },
    DetectRequested,
    SetTarget { key: LauncherKey, target: LauncherTarget }, // Program / SystemDefault / Ask
    ClearTarget { key },                                   // Follow default
    SetArgs { key: LauncherKey, args: Vec<String> },
    BrowseRequested { key: LauncherKey },
    BrowseCompleted { key: LauncherKey, program: LauncherProgram },
    BrowseFailed { message: String },
    PersistFailed { message: String },
    Validated { missing: BTreeMap<LauncherKey, String> },
    LaunchFailed { message: String },
    AskResolved { target: ResolvedTarget },
    AskBrowseRequested,
    AskBrowseCompleted { program: LauncherProgram },
    AskCancelled,
}

pub enum ExternalLaunchersEffect {
    Detect,
    Browse { target: BrowseTarget },        // Panel(LauncherKey) | Ask
    Persist { settings: LauncherSettings }, // app 写用户级 TOML（去抖）
}
```

- `Action::ExternalLaunchers(..)` / `Effect::ExternalLaunchers(..)`，`EditorState` 增加字段；`reduce/external_launchers.rs` 负责切片，`reduce/project.rs` 的 `OpenRequested` 调解析函数。
- `SetTarget` / `ClearTarget` / `SetArgs` 之后统一发 `Persist`；`DetectRequested` 发 `Detect` 并把 `detection = Running`。

## 7. 平台层（app）

### 7.1 能力矩阵（已核实，来源见 research/）

| 能力 | macOS | Windows | Linux |
|---|---|---|---|
| 默认打开 | `/usr/bin/open`（`open::that_detached`） | `ShellExecuteEx`（`open` 开 `shellexecute-on-windows`，或自调） | `xdg-open` → `gio open` → `kde-open*` |
| 指定程序 | `.app` → 进程内 `NSWorkspace`；其它直接 exec | `.exe` 直接 spawn；`.cmd/.bat` → `cmd /C` | 可执行文件直接 spawn |
| Ask 选择器 | **自绘** | **自绘** | **自绘** |
| Browse | `rfd` NSOpenPanel，选 `.app` 或可执行文件 | `rfd` IFileDialog，过滤 `.exe/.cmd/.bat` | `rfd` portal/zenity，选可执行文件 |
| 嗅探 | `.app` 固定路径优先 + 已知 bin 目录（GUI app 无 shell PATH） | PATH + `%LOCALAPPDATA%/%ProgramFiles%` 固定路径 | PATH + 固定路径 |
| detached | `.app` 用 `NSWorkspace` 异步 open；直接 exec 用 Unix double-fork/setsid | `CREATE_NO_WINDOW\|CREATE_NEW_PROCESS_GROUP` | Unix double-fork/setsid |

### 7.2 嗅探（`detect.rs`）

- 候选表是数据，顺序即优先级：Cursor / VS Code / VS Code Insiders / Zed / Windsurf / IntelliJ IDEA / Fleet / RustRover。
- 候选按平台给一组 `CandidateTarget`：`AppBundle(path)` / `Path(path)` / `Cli(name)`；按顺序检查，取第一个命中。
- macOS 先用 `/Applications`、`~/Applications` 的 bundle；再查 `/opt/homebrew/bin`、`/usr/local/bin`、`~/.local/bin`、`~/.cargo/bin` 和 `PATH`。**不假设 GUI 进程有 shell PATH**。
- Windows 先查 `%LOCALAPPDATA%`、`%ProgramFiles%` 等固定路径，再查 Uninstall 注册表项的 `InstallLocation`（覆盖装在其他盘符/自定义目录的应用，见 §18），最后查 `PATH` + `PATHEXT`；**不依赖 `%USERNAME%` 字符串模板**。
- Linux 先查固定路径（`/usr/bin`、`/usr/local/bin`、`/snap/bin`、`/opt/...`），再查 `PATH`。
- 只做文件存在性/可执行性检查，**不再跑 `--version`**（慢、Windows 闪窗、GUI app 可能无 CLI 输出）；工作线程 `external-launchers-detect`。
- 结果只在内存；不落盘。

### 7.3 启动（`launch.rs`）

| 目标 | 实现 |
|---|---|
| `SystemDefault` | `open::that_detached(absolute)` |
| `Program` + macOS `.app`（目录且 `.app` 后缀） | `NSWorkspace` 的 `openURLs:withApplicationAtURL:configuration:completionHandler:`，`activates = true`；从 Kairos 进程发起协作式激活 |
| `Program` + macOS/Linux 可执行文件 | argv 替换后 spawn；Unix `pre_exec(setsid)`（双 fork）或后台线程 reap；stdout/stderr → null |
| `Program` + Windows `.exe` | `Command::new(exe).args(..)` + `CREATE_NO_WINDOW` |
| `Program` + Windows `.cmd/.bat` | `cmd /C <script> <args>`，`CREATE_NO_WINDOW`；文档标注引号限制 |
| `Program` + Linux `.desktop` | v1 拒绝并提示选择可执行文件（后续接 `gio launch` / Exec 字段码） |

- `$FILE` 替换发生在 argv 元素内部；没有 `$FILE` 时追加文件绝对路径；**绝不拼 shell 字符串**。
- 批量 spawn 失败（找不到可执行文件、权限不足、`.app` 不存在）→ 可见错误。
- 不引入 `process-wrap`（它不提供 detach）；不引入 `tauri-plugin-opener` / `open_with`。

### 7.4 Ask 选择器

- 触发：解析结果为 `Ask`（未知类型默认，或用户显式设置）。
- 自绘小窗（`egui::Area` + 模态样式），列出：**已检测应用** + **该行已配置的自定义程序**（去重）+ `System default` + `Choose program…` + `Cancel`。
- 选择语义：只对本次打开生效，不写设置；要固定请回面板设置。
- v1 **不枚举系统全部关联应用**（macOS 的 `NSWorkspace.urlsForApplications(toOpen:)`、Windows `SHAssocEnumHandlers`、Linux `.desktop` 枚举留作后续）；这是已知限制，面板/选择器文案要如实说明。
- `Browse` 复用 `rfd`；取消 → 关闭选择器，不打开。macOS 对话框为 file-or-folder 模式、不加扩展名过滤（`.app` 是目录，CLI 可执行文件也不该被 filter 变灰），选完后由校验决定接不接受。

## 8. 面板 UI

```text
┌ External Launchers ───────────────────────────────────────────────────────┐
│ Detected applications                                             [Detect] │
│  Cursor        /Applications/Cursor.app                                    │
│  VS Code       /Applications/Visual Studio Code.app                        │
│  (none detected — script/shader/document will ask which app to use)        │
├───────────────────────────────────────────────────────────────────────────┤
│ Open with                                                      [Reset all]  │
│  Type            Open with              Source         Status              │
│  ▣ Script        Cursor                 Sniffed        ✓                   │
│  ▣ Shader        Cursor                 Sniffed        ✓                   │
│  ▣ Document      Ask every time         Type default                       │
│  ▣ Texture       System default         Type default                       │
│  …                                                                         │
│  ○ Other files   Ask every time         Type default                       │
├───────────────────────────────────────────────────────────────────────────┤
│ <error/status: save failed, missing program, detection failed…>            │
└───────────────────────────────────────────────────────────────────────────┘
```

- 行菜单选项：检测到的应用、`System default`、`Ask every time`、`Choose program…`、`Follow default`（有覆盖时）、`Reset`（单行）。
- 自定义 `Program` 行展开一行「Arguments」多行文本框（每行一个 argv），500ms 去抖；`.app` 目标隐藏参数行。
- `Reset all` 用 `widgets::modal` 确认；单行 Reset 不需要。
- 皮肤 20 个左右标量（背景、区块头、表头、行文字/次要文字、hover、选中、警告/错误、分隔线、行高、状态行），`#[derive(StyleRow)]` 自动进 Preferences。
- 不改主题系统、不新增 widget；tab 图标 v1 不做。
- v1 行内类型列用文本（family 名 + 扩展名），不画类型图标；行图标留给后续（Project 皮肤已有 `type_icon_root`）。

## 9. 里程碑

**实现状态（2026-11-25）**：M5a 与 M5b 已落地。macOS：`cargo test-crate kairos_editor_core`（72 project tests + 44 lib）、`cargo test-crate kairos_editor_component`（282 lib + 7 + 11）、`cargo test -p kairos_editor_app --bins`（150）全绿，并实机启动 smoke 一次：检测到 2 个已装应用（VS Code、Zed），启动日志无 panic。Windows：目标 `cargo check --all-targets` 绿，待用户实机 smoke。Linux：目标 `cargo check --all-targets` 绿，无实机。

按原 M5a / M5b 两刀，但按本文执行：

**M5a — 模型 + 平台层 + 设置 + 打开分发（无可见面板，约 3–4 人日）**

- core：`FileType::open`、`external_launchers` 切片（state/action/effect/reducer）、`effective_launcher()`、`ProjectEffect::Open { target }`、打开链路接 Ask 状态。
- app：用户级 `settings.rs`（DTO/原子写/去抖/校验）、`detect.rs`（三平台候选表 + 工作线程）、`launch.rs`（平台分派 + argv 替换 + detach）、`rfd` Browse、Ask 选择器的宿主接线、boot 顺序（读设置 → Loaded → Detect）。
- 依赖：`rfd 0.18`；`open` 升 5.4.5 并开 `shellexecute-on-windows`；`windows-sys` 加 `Win32_UI_Shell` feature；不新增其他平台 crate。
- 测试：core 解析表（含缺失兜底、未知类型、来源徽标）、设置 DTO round-trip/坏文件/上限、嗅探顺序与平台候选（临时目录替身）、launch argv 断言（`.cmd`/`.app`/`$FILE`）不启动真 IDE。

**M5b — 面板 UI（约 2.5–3.5 人日）**

- component：面板 + style + `Preferences/Styles/ExternalLaunchersPanel.ron`、Edit 菜单项、Ask 选择器 UI、面板 harness 测试。
- app：面板动作接线（Detect / Browse / 持久化完成 / 保存失败）。
- 验收：§10 的 macOS smoke 全绿。

## 10. 验收与测试

**自动测试**
- `cargo test-crate kairos_editor_core`：解析优先级表、默认表、未知类型、缺失兜底、`FileType::open` 数据、reducer 的 Ask 状态机。
- `cargo test -p kairos_editor_app --bins`：设置读写（临时目录注入）、嗅探候选顺序、launch 构造 argv、boot 顺序。
- `cargo test-crate kairos_editor_component`：面板行渲染、菜单选择、Reset、Detect、Ask 选择器取消/选择、错误态。
- `cargo check --workspace --all-targets`。

**macOS 手动 smoke**
- `Edit ▸ External Launchers` 打开（浮窗 → 拖进 dock → tab 标题正确 → 重启恢复布局）。
- 检测到本机 IDE；把 Script 设为 Cursor → 双击 `.rs` 用 Cursor 打开；把 Texture 设为自定义程序（Browse）→ 双击 `.png` 用该程序打开。
- 未知扩展名 → 自绘 Ask 选择器；选 System default / 某个应用 / Browse / Cancel 四条路径都对。
- 把配置路径改坏 → 面板黄字；双击 → **嗅探兜底**并显示警告（不静默）；应用改回后恢复。
- 重启编辑器设置仍在；删 `external_launchers.toml` 回默认 + 嗅探。
- 写盘失败（`Application Support/Kairos` 设只读）→ 面板错误行可见，设置仍在内存生效。

**Windows / Linux**：代码实现 + `cargo check`；Windows 由用户之后实机 smoke；Linux 暂无机器，验收清单保留、文档标注「未实机验证」。

## 11. 已知限制 / 风险

| 风险 | 处理 |
|---|---|
| Ask 选择器的候选不是 OS 全部关联应用 | v1 文案说明；后续接 macOS NSWorkspace / Windows SHAssocEnumHandlers / Linux .desktop |
| macOS GUI 进程无 shell PATH | 嗅探用固定 bundle/bin 路径优先；不依赖 `$SHELL`/PATH |
| Windows `.cmd` 经 `cmd /C` 的引号规则 | v1 文档标注；参数含特殊字符时可能不完美；后续可解析 `.cmd` 包装的 exe |
| Linux 无实机 | 代码按 freedesktop/xdg 规范实现，标注未验证；后续用户或 CI 补 |
| 用户级设置是新的目录约定 | 只在 app `settings.rs` 一处解析；将来支持工程覆盖只动这一处 |
| 配置程序丢失时静默换应用 | 兜底必须带 `warning`，面板/状态栏可见 |
| 依赖新增 | `rfd`（MIT，Linux portal / 无 GTK）；不引入 ashpd/zbus/tauri |

## 12. 不做（v1）

- 全量应用枚举 / 系统关联写入 / 改 OS 默认应用；
- Launcher 库（多行共享一个 launcher）、工程级覆盖；
- 内部预览/Inspector 的界面实现（`.audio` 已声明 `Internal`，但新的 EditorApp 尚未迁入该 Inspector；见 §16）；
- `.desktop` 的 Exec 字段码启动（v1 拒绝并提示选可执行文件）；
- 行号/列号参数模板、VCS diff/merge 工具、Unity 的其它 External Tools 区块；
- 面板 tab 图标。

## 13. 依据

- [rust-launcher-ecosystem.md](./research/rust-launcher-ecosystem.md)：`open` / `rfd` / `native-dialog` / 枚举 API 的一手对比。
- [platform-launch-capabilities.md](./research/platform-launch-capabilities.md)：三平台能力矩阵、SHOpenWithDialog、NSWorkspace、portal ask、detached、macOS PATH。
- 关键一手源：<https://docs.rs/open/5.4.5/open/>、<https://learn.microsoft.com/en-us/windows/win32/api/shlobj_core/nf-shlobj_core-shopenwithdialog>、<https://developer.apple.com/documentation/appkit/nsworkspace/urlsforapplications(toopen:)-ualk>、<https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.OpenURI.html>。

## 14. Project 右键菜单：Open / Open With（2026-12-24）

**用户确认的交互**

1. 行菜单顶部（`Create` 之前）放 `Open`、`Open With`；`Open With` **直接展开子菜单**，不是再弹一个选择窗。
2. `Open With` 与现有 Ask 一次性选择器用**同一份候选**：`System default`、检测到的应用（按 `Script Editor` / `3D Editor` 分组）、
   已配置的自定义程序、`Choose program…`。不放 `Ask every time` / `Follow default`（它们是在改默认设置）。
3. `Open` 的语义就是「当前生效的打开方式」，与双击 / Enter 相同：用户覆盖 → Sniffed 默认 → 类型默认；`Ask` 调出现有选择器，
   缺失程序的嗅探兜底与警告也沿用。文件夹的 `Open` 等同于双击进入目录；`Open With` 只给文件。
4. 多选可以用 `Open`（`Open With` 不出现）：对选区里的每个文件各发一次 `OpenRequested`，各按自己的生效目标打开。
   选区含文件夹时不批量导航；只有单个文件夹的 `Open` 进入它。空白内容区的菜单与根目录不提供 `Open`。

**一次性语义**：`Open With` 选中的目标只用于这一次，不修改 External Launchers 的 override / 默认编辑器，不落盘。
- `ProjectAction::OpenWithRequested { path, target }` 直接把用户选的 `ResolvedTarget` 交给现有的 `ProjectEffect::Open`；
  不查设置、不套缺失兜底（显式选择失败就按启动失败报错）。
- `Open With ▸ Choose program…` 走新的一次性原生 picker：`ProjectAction::OpenWithBrowseRequested` → `BrowseTarget::OpenWith(path)`
  → `ExternalLaunchersAction::OpenWithBrowseCompleted { path, program }`。取消不产生 action / 状态，失败写 Project 状态栏。
- 菜单的候选来源仍是 core 的 `ask_candidates()`；`AskCandidate.kind` 记录应用在哪个检测分组，Ask 选择器保持原来的平铺列表。

**多选逐个 Ask**：`ExternalLaunchersState.pending_ask_queue` 保证多选里有多个目标解析为 `Ask` 时按选择顺序依次询问：
当前选择器回答（或取消）一个后，下一个才成为 `pending_ask`，不会覆盖屏幕上正显示的问题。直接可启动的文件立即发射 `ProjectEffect::Open`。

**分组来源**：`DetectedAppKind` 派生 `strum::EnumIter` + `strum::Display`，组名写在 variant 的 `#[strum(to_string = ...)]` 上；
Open With 与 External Launchers 的行菜单都遍历 `DetectedAppKind::iter()`，以后新增 kind 会自动出现在菜单里，不再维护手写数组。

**测试**：core：显式目标只用一次且不改设置、文件限定、Browse 请求/完成、Ask 队列与取消推进；component：文件/文件夹/空白菜单、
分组候选与一次性点击、多选 `Open`。`Open` 与双击共用 `OpenRequested`，无需第二条解析路径。


## 15. 四组 Sniffed 与可安装软件（2026-12-24，已落地）

### 15.1 四个编辑器组

- `DetectedAppKind`：`ScriptEditor`（Zed）、`ArtEditor`（Blender）、`ImageEditor`（Krita）、`AudioEditor`（Audacity）；
  `strum::EnumIter` 驱动分区标题和行菜单的子菜单，`Display` 提供 `Script Editor` / `3D Editor` / `Image Editor` / `Audio Editor`。
- 分区标题不再带 `Detected`（未安装也会有条目）；检测到的应用在上，未检测到的目录条目在下。
- `LauncherSettings.default_editors` 是 `BTreeMap<DetectedAppKind, String>`，不再为每个组各加一份字段；
  `SetDefaultEditor` 和 `sniffed_editor()` 都不需要匹配 kind。
- 设置 DTO 的 `[default_editors]` key 来自 `DetectedAppKind::settings_key()`（variant 名的 snake case），旧的
  `default_script_editor` / `default_art_editor` 顶层字段只读迁移；`installed_apps` 记录本编辑器装过的应用路径。
- 未检测到编辑器时：Script/3D 的 Sniffed 文件回落到 `Ask`，Image 与 Audio Source 回落到现有的 `SystemDefault`。
  没有 `default_editors` 条目时，该组第一个已检测应用仍是默认（原有规则）。

### 15.2 类型声明就是映射

不维护 `extension -> DetectedAppKind` 的表：

```rust
#[kairos_file_family::file_family(
    id = "texture", extensions = ["png"], ...
    open = sniffed(ImageEditor, system_default),
)]
impl Asset for Texture {}
```

- `#[file_family]` 的 `open = sniffed(Kind, ask|system_default)` 直接写入
  `OpenDefault::Sniffed { kind, fallback }`；`kind` 是 `kairos_file_family::DetectedAppKind` 的 variant。
- `DetectedAppKind` 本体从 `kairos_editor_core` 迁到 `kairos_file_family`（core 再导出），因为类型声明需要拥有它。
- 当前映射：`Texture (.png) -> ImageEditor`；`Audio Source`（`.ogg/.wav`） -> `AudioEditor`；`Audio`（`.audio`）是 `Internal(Inspector)`（§16）；
  Script/3D 的既有文件族只改成同一语法。以后新增文件族只需写自己的 `#[file_family(open = sniffed(...))]`。
- 默认编辑器的 tooltip 也从 `FileTypeRegistry` 的 `OpenDefault::Sniffed` 反查，不写「哪些类型属于哪一组」的文案表。

### 15.3 可安装目录与交互

目录（`INSTALLABLE_APPS`）只包含软件身份和固定信息：`id`、`label`、`kind`、macOS `bundle_name`、官方来源名、许可字样/链接。
当前 4 条：Zed、Blender、Krita、Audacity；没有版本号、下载 URL 或校验值。

- 目录条目未检测到：对应分区仍有该应用行，显示 `Not installed` 和 `Install…` 按钮；已检测到时不重复提供安装。
  检测正在跑时显示 `Checking…`（避免把正在检测的已装应用误显示成可安装），手动 Detect 期间也不可点 Install。
- 点 `Install…` → `InstallRequested` → core 进入 `InstallState::Preparing`，弹窗前先向该软件官方源查最新稳定版
  （`ResolveInstall` effect、`external-launchers-install-release` 工作线程）。
- 设置弹窗显示软件/组/官方来源、最新稳定版、下载大小、许可；最终路径显示在 `Install to` 下的深色路径栏里，
  `Choose…` 内嵌在栏的右端（过长路径单行省略号截断，悬停显示完整路径），点 `Choose…` 用 `rfd` 选目录。
  所选目录是存放应用自身文件夹的上级目录：macOS 直接把 `.app` 放进该目录，Windows 在该目录内创建应用自己的文件夹
  （`Zed`、`Blender Foundation\Blender`、`Krita (x64)`、`Audacity 4`），路径栏始终显示最终 `.app` / exe 路径。
  底部 `Cancel` / `Download and Install`；元数据失败显示原因、`Retry`、`Cancel`。
- 点 `Download and Install` 后弹窗立即关闭，core 进入 `InstallState::Active`，效果 `Install` 启动
  `external-launchers-install` 工作线程。对应行改为下载进度条（已下载/总大小/百分比）、`Verifying…`、`Installing…`，
  始终可 `Cancel`。一次只能有一个 Preparing/Active；其他 `Install…` 按钮禁用。
- 安装成功：自动使用选择或默认目的地，把 `.app` 复制到该目录，记录实际路径到 `settings.installed_apps`，
  自动重新 Detect（`external-launchers-detect` 会把记录路径放在候选探测的第一位，重启后也能找到自定义位置），
  弹出完成框（版本、最终路径）。`Done`/Esc 关闭，不修改任何默认打开方式。
- 失败：行内保留失败阶段与原因，`Retry` 用新 generation 重来、`Dismiss` 关闭；下载/校验/安装失败都会清理临时 `.dmg`。
  取消会设置取消信号并丢弃任务，旧 generation 的进度/完成 action 被忽略。
- 任务状态在 `EditorState::external_launchers.install`，不在面板实例里：关闭 External Launchers 面板、切 tab、做别的事
  都不影响下载；重新打开面板看到同一状态。退出编辑器会取消任务；v1 不跨重启续传，也不自动更新/卸载。
- 平台范围：目录应用只在 `install_supported()` 为真的平台可安装（本段交付时为 macOS；2026-12-27 起 Windows 也可安装，见 §20）；其他平台仍显示未安装条目但没有安装按钮。
  Windows/Linux 的官方安装器/包格式未在本次交付中承诺。

### 15.4 版本信息、官方源与校验

不稳定/测试版不取；点安装时查一次，没有把任何版本号/下载 URL 硬编码进 Kairos：

| 应用 | 版本信息与下载来源 | 校验 |
|---|---|---|
| Zed | `cloud.zed.dev/releases/stable/latest/asset?asset=zed&os=macos&arch=...` 返回同源 `version` + GitHub Release URL | GitHub expanded assets 的该 asset SHA-256 + macOS codesign + Gatekeeper |
| Blender | `builder.blender.org/download/daily/?format=json&v=2` 中 `release_cycle=stable`、`risk_id=stable`、darwin/dmg，按本机架构取最新 semver | 该条 `checksum` + codesign + Gatekeeper；`size` 同条给出 |
| Krita | `krita.org/en/download/` 的推荐稳定版（不能取最高目录名：5.3.5 推荐稳定，6.0.5 仍是测试版）→ `download.kde.org/stable/krita/<v>/krita-<v>-signed.dmg` | 官方 `.sha256` + codesign + Gatekeeper |
| Audacity | `audacityteam.org/download/` 的 `Current version` + GitHub Release 的 `audacity-macOS-<v>-<arm64\|x86_64>.dmg` | Release `CHECKSUMS.txt` 对应行（含 size）+ codesign + Gatekeeper |

安装 workers 的步骤：HTTPS 下载（临时目录、按 100 ms 节流发进度）→ 关闭流后流式 SHA-256 → 与官方值比较 →
必要时核对 size → `hdiutil attach -nobrowse -readonly -mountpoint <temp>` → 只接受目录里 `app.bundle_name` 的 `.app` →
`codesign --verify --deep --strict --verbose=2` → `/usr/sbin/spctl --assess --type execute`（Gatekeeper/notarization）→ `ditto` 到目的地 → unmount + 删除 scratch。
Bundle 名称：`Zed.app`、`Blender.app`、`krita.app`、`Audacity 4.app`（Audacity 4 的官方镜像叫 `Audacity 4.app`）。
只接受 HTTPS 和对应官方域名/官方发布元数据给出的 URL；元数据解析失败就不再猜 URL/版本。

### 15.5 平台与测试

- 平台：macOS 的下载/安装、签名校验本次实机跑通；Windows/Linux 只保留共享模型/目录 UI（无安装按钮），没有承诺安装。
- 自动测试：
  - core：四个组的 Sniffed 解析（Texture → Image Editor，Audio Source → Audio Editor；Audio 资产 → Internal）；`SetDefaultEditor` 的通用 map；
    install 状态机的请求、元数据成功/失败、目录选择、启动、进度、阶段、成功记录路径、Detect、失败/重试、取消与 stale 防护。
  - component：未检测到仍有 4 个 Install 行；检测中不可安装；设置弹窗字段和 Confirm/Choose/Cancel；进度行与 Cancel；失败行与 Retry；完成框。
  - app：settings DTO 的新 map/旧字段迁移/`installed_apps` round-trip；四个官方源解析的纯函数/样例；官方哈希解析；
    用本地临时目录做目标校验、SHA-256、真实 worker 的受控路径。
  - 手工 live tests（`#[ignore]`）：`resolve_each_official_release`；`KAIROS_LIVE_INSTALL_APP=zed|blender|krita|audacity cargo test -p kairos_editor_app live_install_smoke -- --ignored`。
    2026-12-24 四个 app 都已从各自官方源下载、校验并安装到临时目录成功（未覆盖系统 `/Applications`）。
    网络层使用 ureq：非 Windows 用纯 Rust TLS（rustls），Windows 用 native-tls / SChannel（Windows 向交叉编译检查通过，Linux 未做目标实机检查）。

## 16. 追补：进度条 widget、`.audio` 内部视图与 `.glb` 导入（2026-12-24）

### 16.1 下载进度条是共享 widget

`kairos_editor_widgets::progress::ProgressBar` 现在是唯一的进度条实现，External Launchers 不再直接
`painter.rect_filled`：

- `ProgressBar::new(0.0..=1.0)` 钳制进度（非有限值当 0）；`.track(color)` / `.fill(color)` 传当前皮肤的
  `divider` / `accent`，`.height(..)` / `.corner_radius(..)` 控制形状。省略颜色时取 egui 主题色。
- 实现 `Widget`（可 `ui.add` / `ui.place`，注册 `Role::ProgressIndicator` 和百分比值）并保留
  `paint_in(ui, rect)` 给已手量行的 chrome 直接画。安装行用 `ui.place` 放进它算好的 3 px 轨道，不
  移动当前行的光标；下载、文本和 `Cancel` 仍由 External Launchers 自己布局。
- widget 单测覆盖：0.25 的填充宽度与颜色、非有限值/越界钳制、`place` 不改父 UI 光标。

### 16.2 `.audio` 不是 Audacity 的输入

`.audio` 是项目里的 TOML 序列化资产（引用 GUID 指向的 `audio_source` 原始 `.ogg` / `.wav`）。
`AudioAsset` 的 `#[file_family]` 改为 `open = internal_inspector`，`effective_launcher()` 返回
`ResolvedTarget::Internal(Inspector)`、`LauncherSource::Internal`，即使检测到 Audacity 也一样。
`AudioSource` 保持 `open = sniffed(AudioEditor, system_default)`：`.ogg` / `.wav` 才交给 Audacity。

当前 EditorApp 尚未迁入内部音频 Inspector，因此点击 `.audio` 仍显示既有的
`this file type has no internal view yet`，不会再把 TOML 包装文件错误地交给 Audacity；内部视图
本身属于后续类型任务，不在这次映射修正里。

### 16.3 `.glb` 是导入，不是 Blender 文档

- 新增 `kairos_file_family::OpenIntent { Open, Import }` 与 `FileType.open_intent`。它不是新的扩展名
  表：直接来自已存在的 `FileFamilyRole::Source`（“source file an importer reads”），`Source` 为
  `Import`，其余为 `Open`。`OpenDefault::Sniffed(ArtEditor, ask)` 不动。
- `ProjectEffect::Open` 带 `intent`（由 reducer 的单一 `open_effect` 从 `FileTypeRegistry` 得出），
  `launch::plan` 按 intent 选择 `program_plan` 或 `import_plan`。普通文档/脚本的打开链路不变。
- Blender 的 importer adapter：给 Blender 传 glTF import operator，而不是把 `.glb` 当 `.blend` 文档参数：
  `--python-exit-code 1 --python-expr "import bpy, sys; bpy.ops.wm.read_homefile(use_empty=True); bpy.ops.import_scene.gltf(filepath=sys.argv[sys.argv.index('--') + 1])" -- <absolute path>`（空场景后 import，不混入启动 Cube）。
  路径永远走 argv 的 `--` 段，不拼进 Python 字符串。macOS 的 `.app` 用 `NSWorkspace`
  `openApplicationAtURL:configuration:completionHandler:` 的 `createsNewApplicationInstance = true` + `arguments`
  （新实例才会收到参数，见 §17）；CLI 可执行文件直接 spawn。
  已用本机 Blender 5.2.2 LTS 实跑等价命令，成功把 `res/models/Cube.glb` 导入空场景。
- 该 adapter 只按程序路径/名称识别 Blender（软件适配，不是文件类型映射）；其他程序被选为 `.glb`
  的导入目标时给出可见错误而非再传一个必然失败的位置参数。`System default` 的 OS 关联语义不变。
- 测试：`OpenIntent` 的来源/非来源映射；`OpenRequested` 打开 `.glb` 时 effect 的 intent 为 `Import`；
  Blender CLI argv 的表达式与带引号路径、macOS `.app` 的 `--args` 分支、非 Blender 的显式拒绝。

## 17. 追补：macOS 前台激活与列表自动刷新（2026-12-24）

### 17.1 打开 Blender / Krita 后窗口落到后台

原因不在 Blender/Krita，而在原 macOS 启动分支用 `/usr/bin/open` 子进程打开 `.app`。macOS 14 起
激活是 cooperative activation：只有当前 active app 能给出有效的激活上下文。`open` 子进程发出的
隐式激活请求会被系统忽略，于是文件确实打开了，但窗口可能留在 Kairos 后面。“有时”是因为已经在前台、
Space/全屏状态不同、或启动较慢时窗口出现才发出激活，结果不一致。

第一次修复：macOS `.app` 的打开不再跑 `open(1)`，改为 Kairos 进程内调用 `NSWorkspace`：

- 普通文档打开：`openURLs:withApplicationAtURL:configuration:completionHandler:`，
  `NSWorkspaceOpenConfiguration.activates = true`；
- `.glb` 导入：`openApplicationAtURL:configuration:completionHandler:`，仍然 `createsNewApplicationInstance = true`
  并传 `arguments`（glTF import expression 与文件路径），`activates = true`。

Apple 的 [cooperative activation 文档](https://developer.apple.com/documentation/appkit/passing-control-from-one-app-to-another-with-cooperative-activation)
说明 `NSWorkspace` 打开 URL/应用时自动处理交接（active app 先 yield，目标再 activate），因此不再经过
会丢失激活上下文的子进程。`SystemDefault` 与只给可执行文件的 `Program` 分支保持原样。

**用户实测说明只设置 `activates = true` 还不够**：Audacity 稳定前台，Blender 稳定留在 Kairos 后面，
Krita 随机。`activates` 是异步的激活请求，不是保证；完成回调可能在 LaunchServices 已启动目标、但目标
还没有成为 active 时返回。是否主动激活自己因 app 而异，于是表现为“Audacity 稳定、Blender 不置顶、
Krita 随机”。

二轮修复在 `NSWorkspace` 的完成回调里补一个一次性交接（`kairos_editor_app/src/external_launchers/launch.rs`）：

- 回调在并发队列上执行；把 `NSRunningApplication` 持有后经 `dispatch2::run_on_main` 回到主线程；
- 若目标已 active，跳过，不重复请求；
- 否则由 Kairos 调 `yieldActivationToApplication`，再对目标调
  `activateFromApplication:options:`（`ActivateAllWindows`）；旧系统或该请求返回 false 时退回
  `activateWithOptions:`，仍失败才记 warn；
- 不轮询、不重试。系统仍按 Space / 全屏策略决定哪个窗口在前；用户随后切到别的 app，Kairos 不会
  反复抢焦点或把它拉回来。

依据：[`NSWorkspaceOpenConfiguration.activates`](https://developer.apple.com/documentation/appkit/nsworkspace/openconfiguration/activates)
只说明系统会把 app 置于前景；[`NSRunningApplication.activate(from:options:)`](https://developer.apple.com/documentation/appkit/nsrunningapplication/activate(from:options:))
明确要求 cooperative activation 的发起方先 yield。本次补的就是这一步显式交接。

### 17.2 打开/回到面板时自动刷新

`ExternalLaunchersPanel` 记录最后一次 committed 绘制的 `egui` frame：fresh 实例的第一帧，或
`cumulative_frame_nr` 比上一可见帧大 1 以上（即切走再切回 / 面板重开）时，如果没有正在跑的检测，
会发一次 `DetectRequested`。另外 `WindowFocused(true)` 表示 App 重新被激活（例如刚从 Finder 删除
app 后回来），也触发一次。连续可见的帧不轮询，用户之前接受的“打开着时不实时更新”保持不变；
手工 `Detect` 仍在。丢弃的 egui pass 不消费自动刷新机会。

行为取舍参考：同类工具通常把已发现列表当缓存，在面板/选择器打开时重新发现，并保留显式 Refresh 兜底；
[VS Code 的 Python Environment Managers 文档](https://code.visualstudio.com/docs/python/environments)
也把 discovery cache 可能 stale 时的 Refresh 作为排障手段。
本实现做到“重新可见 + 回到 app 自动刷新”，没有做持续文件系统监听；这已经覆盖用户描述的场景，
又不在后台每帧扫描。

测试：component 的 `opening_the_panel_requests_fresh_detection_once_per_visible_session`、
`returning_to_the_app_refreshes_a_visible_panel`、`a_visible_session_does_not_supersede_a_running_detection`；
`Harness` 的 warm-up 只消费首个自动请求，其余控件测试从稳定画布开始。

### 17.3 文件家族 id / asset_type 与显示名

`audio_source` 的 `id` 和 `asset_type` 值相同，但它们是不同语义：`id` 是编辑器用的文件家族键
（设置、搜索、打开策略），`asset_type` 是写进 `.meta` 的项目资产类型。不能把两个字段合并成
一个：`.mesh` 的家族是 `mesh_asset`，资产类型是 `mesh`；`.glb` 是 `source` 家族，没有资产类型。

但同值时不需要写两遍。`project_asset` 的 `asset_type` 现在是可选的：省略时宏把 `id` 作为
`asset_type` 与 `ProjectAssetType::PROJECT_ASSET_TYPE`；只有两者不同才写显式覆盖（目前只剩
`mesh_asset -> mesh`）。`audio` / `audio_source` / `texture` / `material` / `shader` / `font`
已删掉重复的 `asset_type = "..."` 字面量。

External Launchers 的家族显示名不再只把首字母大写：`family_label` 按 `_` 分词后逐词首字母大写，
所以 `audio_source` 显示为 **Audio Source**，`mesh_asset` 显示为 **Mesh Asset**。id 保持稳定的
snake_case 词汇，不增加第二份显示名表。

## 18. 追补：Windows 自定义安装位置的嗅探（2026-12-27）

**现象**：Windows 机器上 Blender 5.2.2 装在 `D:\Blender\`、Krita 5.3.4.1 装在 `D:\Krita (x64)\`（Zed 在 `D:\Zed\`），
External Launchers 没有检测到 Blender / Krita，只显示可安装目录里的 `Not installed`。

**原因**：Windows 候选表只探测 `%ProgramFiles%` / `%LOCALAPPDATA%` 下的默认目录和 `PATH`；这两个程序都不在默认目录，
安装器也没有把 `blender.exe` / `krita.exe` 加进 `PATH`，用户级 `external_launchers.toml` 又不存在，固定路径全部落空。
安装器把真实位置写在 Windows 的 Uninstall 注册表项里（`DisplayName`、`DisplayVersion`、`InstallLocation`、`UninstallString`），
检测器之前没有读它。

**修复**：
- `kairos_editor_platform::external_apps::registered_apps()`（`external_apps/registry.rs`，`Win32_System_Registry`）读取
  `HKLM` / `HKCU` 的 `SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall` 的 64/32 位视图，返回带 `InstallLocation` 的条目；
  缺键、坏值、非绝对路径都跳过，不影响检测。
- `detect.rs` 的 Windows 候选表在固定默认目录之后、`PATH` 之前，按 `DisplayName` 匹配候选（VS Code 与 Insiders 分开），
  用 `InstallLocation` + 每个应用的相对可执行文件名生成探测路径（Blender `blender.exe`；Krita `bin\krita.exe` / `krita.exe`；
  Audacity `Audacity.exe` / `bin\Audacity.exe`；Zed `Zed.exe`；IDE 同理）。
- 同一应用有多条注册表记录时：独立安装排在 Steam 托管副本之前（`UninstallString` 指向 `steam.exe` 或路径含 `steamapps`），
  同类按 `DisplayVersion` 数字从新到旧；本机同时有 Steam Blender 5.3.1 与独立 Blender 5.2.2 时选择后者。
- 仍然只检查文件存在性，不启动子进程；工作线程不变。`Choose program…` / 用户覆盖路径保持原样。

**本机验证（2026-12-27）**：检测结果 `Zed -> D:\Zed\Zed.exe`、`Blender -> D:\Blender\blender.exe`、
`Krita -> D:\Krita (x64)\bin\krita.exe`。新增 Windows 单测覆盖：注册表安装位置映射与独立版优先、版本排序、显示名匹配、
临时目录中仅靠注册表位置被检测到。

## 19. 追补：Windows 检测到的应用没有图标与编译警告（2026-12-27）

**现象**：Windows 上检测到 Blender / Krita 后，External Launchers 的检测行只有首字母占位块，没有真实图标
（Zed 有时正常）。

**原因**：`AppIcons` 为每个检测到的应用各起一个 `external-launcher-icon` 工作线程并发调用 `SHGetFileInfoW`。
多个新线程同时首次调用这个 shell API 时并不可靠，部分调用会直接失败（本机复现：3 个并发线程中 2 个返回 `None`）；
`AppIcons` 又把提取失败记为 `Failed` 永久缓存，于是整个会话都显示占位字母。单独或串行调用时全部成功。

**修复**（`kairos_editor_platform/src/external_apps/icons.rs`，Windows 分支）：
- 提取入口用 `CoInitializeEx(COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE)` 进入 COM 单线程套间，
  成功时在 `Drop` 里配对 `CoUninitialize`；
- 进程级互斥锁串行化 `icon_bytes` 的 shell 调用（仍在后台工作线程执行，不阻塞 UI）；
- 新增并发回归测试：8 轮 × 4 个线程同时提取系统 `cmd.exe` 的图标，全部必须返回非空图标数据。

**本机验证（2026-12-27）**：Blender 图标解出 48×48、可见像素 1412；Krita 1318；Zed 2243。连续 10 轮 × 3 线程并发提取全部成功。

**编译警告**：`kairos_editor_app/src/external_launchers/install.rs` 的 `MAX_RESPONSE_BYTES` 与 `valid_version`
只被发布源解析使用，非 macOS 目标曾报 `dead_code`；当时按 `target_os = "macos"` 条件编译。
Windows 安装支持落地后改为 `any(target_os = "macos", target_os = "windows")`
（`version_after` 同时被跨平台单测使用，按 `any(target_os = "macos", target_os = "windows", test)` 编译，见 §20）。
`cargo check --workspace --all-targets` 零警告。

## 20. 追补：Windows 一键下载安装（2026-12-27）

**范围**：四个目录应用（Zed / Blender / Krita / Audacity）在 Windows 上也有完整的
`Install… → 解析官方发布 → Download and Install → 校验 → 静默安装 → 写入 installed_apps → 重新 Detect` 链路。
Linux 仍只保留共享模型与目录行；`install_supported()` 现在是 `cfg!(any(target_os = "macos", target_os = "windows"))`。

### 20.1 官方来源、校验、静默参数与落点

| 应用 | Windows 官方资产 | 校验锚点 | 安装引擎与静默参数 | 默认目录 → 记录的可执行文件 |
|---|---|---|---|---|
| Zed | `cloud.zed.dev/releases/stable/latest/asset?asset=zed&os=windows&arch=<x86_64\|aarch64>` → GitHub `zed-industries/zed` 的 `Zed-<arch>.exe` | GitHub Release 资产页的 SHA-256 | Inno Setup：`/VERYSILENT /SUPPRESSMSGBOXES /NORESTART /SP- /DIR="<dir>"`；按用户安装，不提权（若 Windows 要求提权则回退 `runas`） | `%LOCALAPPDATA%\Programs\Zed\Zed.exe` |
| Blender | `builder.blender.org/download/daily/?format=json&v=2` 中 `platform=windows`、`file_extension=msi`、`release_cycle=stable`、`risk_id=stable`；x64 优先 `-windows.x64` 资产（架构别名 `amd64`/`x64` 取官方 x64 命名），arm64 取 `-windows.arm64` | API 的 `checksum`（SHA-256）与 `file_size` | WiX MSI：`msiexec.exe /i <msi> /qn /norestart /L*v <log> INSTALL_ROOT="<dir>"`；`runas` 提权 | `%ProgramFiles%\Blender Foundation\Blender\blender.exe` |
| Krita | `krita.org/en/download/` 的推荐稳定版 `Download Krita <version>` → `https://download.kde.org/stable/krita/<v>/krita-x64-<v>-setup.exe`（仅 x86_64） | 同 URL `.sha256` | NSIS：`/S /D=<dir>`（`/D=` 必须是最后一个参数且不加引号，路径含空格也如此）；`runas` 提权 | `%ProgramFiles%\Krita (x64)\bin\krita.exe` |
| Audacity | `audacityteam.org/download/` 的 `Current version:` → GitHub `audacity/audacity` 的 `audacity-win-<v>-<x86_64\|arm64>.msi` | Release `CHECKSUMS.txt` 的 SHA-256 与长度 | WiX MSI：同 Blender（`INSTALL_ROOT="<dir>"`）；`runas` 提权 | `%ProgramFiles%\Audacity 4\bin\Audacity4.exe` |

- **不硬编码版本、URL 或哈希**：每次安装现查厂商元数据（`resolve_release` 在 Windows 与 macOS 共用解析器，
  按平台选择资产名/后缀/架构拼写）。
- **先校验后执行**：下载到 `kairos-install-*` 临时目录 → SHA-256 与官方值比较（以及可选的字节数比较）→ 通过后才调用安装器。
  安装器文件名从官方 URL 末段取得并拒绝路径穿越/查询串。
- **提权与等待**（`kairos_editor_platform::external_apps::installer::run_installer`）：
  `ShellExecuteExW` 以 `open`（Zed，按用户）或 `runas`（MSI、Krita；UAC 提示一次）启动，`SEE_MASK_NOCLOSEPROCESS`
  等安装器退出并读取退出码；MSI 退出码 `0` / `3010` / `1641` 视为成功（`3010`/`1641` 表示需要重启但应用文件已就位）。
  UAC 被取消（`ERROR_CANCELLED`）给出明确的可见错误；`ERROR_ELEVATION_REQUIRED` 会自动改用 `runas` 重试一次。
- **安装成功的判据**：`installable_path(app, destination_dir)` 指向的可执行文件真实存在；否则报
  “installer finished but … was not created”。成功后沿用既有 `InstallSucceeded`：把该 exe 路径写入
  `settings.installed_apps`，发 `Detect`；检测器 `with_installed_paths` 把它放在候选探测首位，
  Uninstall 注册表和固定目录探测也能独立找到（`detect.rs` 补了 Audacity 4 的 `bin\Audacity4.exe` 与
  Blender 无版本目录 `Blender Foundation\Blender\blender.exe`）。
- **默认目录与最终路径**：`INSTALLABLE_APPS` 的 `windows_install_dir` / `windows_exe` / `windows_per_user`
  定义 Windows 厂商布局。`default_install_directory(app)` 返回存放应用自身文件夹的默认上级目录：Windows 为
  `%LOCALAPPDATA%\Programs`（Zed）或 `%ProgramFiles%`（其余三个），macOS 为 `/Applications`。
  `installable_root(app, dir)` 返回该目录下应用自己的安装文件夹：Windows 为 `dir/windows_install_dir`
  （`D:\Apps\Zed`、`D:\Apps\Blender Foundation\Blender`、`D:\Apps\Krita (x64)`、`D:\Apps\Audacity 4`），
  macOS 为 `dir/<bundle_name>.app`；`installable_path(app, dir)` 返回其下的最终可执行文件（macOS 即该 `.app`）。
  安装 worker 把 `installable_root` 传给 `INSTALL_ROOT` / `/DIR=` / `/D=`，所以选择 `D:\Apps` 时 Audacity 落在
  `D:\Apps\Audacity 4\bin\Audacity4.exe`，不会把 `bin/` 等文件直接摊在 `D:\Apps`。设置弹窗的 “Install to” 和完成弹窗
  显示最终 exe 路径；`Choose…` 选择的是上级目录。
- **安装路径栏（2026-12-27 追补）**：设置弹窗的 `Install to` 下不再是裸文本 + 独立按钮，而是一条深色内凹路径栏
  （由共享 `ModalStyle.fill` 派生的不透明深色 + 1 px 描边，深浅色模式自动适配，不新增皮肤 token）；`Choose…`
  内嵌在栏右端，与路径之间以 1 px 竖线分隔，悬停/按下有填充反馈；过长路径单行省略号截断，悬停显示完整路径。
  `install_path_bar` 的回归测试断言：路径栏比弹窗底色暗、路径与按钮文字都在栏内、按钮可点击区域包在栏内、
  长路径确实被 elide 且不超过按钮左缘。
- **安装过程的取消**：下载/校验阶段仍可在工作线程分块边界立即取消；一旦进入提权安装阶段，取消会等待安装器进程退出，
  不强行终止 Windows Installer/安装器（UI 仍保持响应）。
- **提示文案**：Windows 上对需要提权的应用，设置弹窗显示
  “Windows will ask for administrator permission (UAC) before installing.”。

### 20.2 同时修复

- Windows HTTPS 请求此前用 ureq 的 `native-tls`（SChannel）但根证书仍是默认 webpki 集合，实际请求会失败：
  `native-tls: unable to find any user-specified roots in the final cert chain`。`tls_config()` 现在显式
  `RootCerts::PlatformVerifier`，由 Windows 证书store 校验。
- COM 单线程套间抽到 `kairos_editor_platform/src/external_apps/com.rs`，图标提取与安装 worker 共用同一 RAII 守卫。

### 20.3 验证（2026-12-27）

- **实网元数据**：`resolve_each_official_release`（`--ignored`）在本机解析出
  Zed 1.33.0（`Zed-x86_64.exe`，71,222,488 字节）、
  Blender 5.3.1（`blender-5.3.1-…-windows.x64-release.msi`，383,524,864 字节）、
  Krita 5.3.5（`krita-x64-5.3.5-setup.exe`，165,679,320 字节）、
  Audacity 4.0.2（`audacity-win-4.0.2-x86_64.msi`，49,823,744 字节）；哈希与厂商页面/winget 清单一致。
- **MSI 结构核对**：用 WindowsInstaller COM 读取 Blender 5.3.1 与 Audacity 4.0.2 的 MSI：
  两者都以 `INSTALL_ROOT` 为安装目录属性；Blender 的 `blender.exe` 在 `INSTALL_ROOT` 根，
  Audacity 的 `Audacity4.exe` 在 `INSTALL_ROOT\bin`。对 Audacity MSI 实际执行
  `msiexec /a … TARGETDIR=<temp>` 管理解包，产物确为 `Audacity 4\bin\Audacity4.exe`。
- **自动测试**：app 的 `external_launchers::install` 14 项（新增 Windows 静默参数/引号规则/文件名约束/
  Blender 资产选择/Windows 资产命名/自定义目录下三种安装器均指向应用子文件夹）；core 新增 Windows 默认上级目录、
  自定义目录创建应用子文件夹测试；
  platform 新增 `run_installer` 对隐藏 `cmd.exe` 的真实 `ShellExecuteExW` 启动-等待-退出码测试；
  component 外部启动器 55 项通过（含 setup 弹窗与安装路径栏）。`cargo check --workspace --all-targets` 零警告。
- **未执行的真实安装**：本机已有用户的 Zed / Blender / Krita，且提权安装需要 UAC 交互并会改动系统，
  未在本机实际跑四款应用的提权端到端安装；`KAIROS_LIVE_INSTALL_APP=audacity cargo test -p kairos_editor_app --bin kairos_editor_app live_install_smoke -- --ignored`
  可在允许 UAC 的测试环境跑真实下载-校验-安装（安装到临时目录下的应用文件夹）。
