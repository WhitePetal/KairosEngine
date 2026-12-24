# External Launchers（跨平台修订）

> **状态**：2026-11-25 需求 + 2026-11-25 跨平台修订，用户已拍板（见 §1）。
> **取代**：本文取代 `README.md` §2.14 中与平台相关的实现细节（§2.14.4–§2.14.7）、§2.14.9 的 P1–P3，以及 M5a / M5b 的交付清单；§2.14 的问题分析、默认表与风险清单仍然有效。
> **调研依据**：[rust-launcher-ecosystem.md](./research/rust-launcher-ecosystem.md)、[platform-launch-capabilities.md](./research/platform-launch-capabilities.md)。

> **2026-12-24 UI 调整（已落地）**：检测区按应用类别分成 **Detected Script Editor** 与 **Detected 3D Editor**（Blender / 3ds Max / Maya）。
> 两个区各有一个 `Default for Sniffed` 下拉（设置 `default_script_editor` / `default_art_editor`；未选择时直接显示并使用该类第一个已检测的软件，不提供
> 「First detected」项）。脚本类 `Sniffed`（Script / Shader / Document / Toml）走前者，`.glb`（model）走后者并同样显示 `Sniffed` Source。
> 检测到的应用与 Open with 的文件族行都带图标（应用图标由 host 经系统 API 提取，文件族图标复用 Project 的 `type_icon_root`）；
> Open with 的行菜单把检测到的应用收进 `Script Editor` / `3D Editor` 二级菜单。底部 `N detected application(s)` 计数行移除，
> 仅在错误/缺失程序时才画问题条；Status 改为矢量对勾 + 悬停说明。
>
> **2026-12-24 Project 右键菜单补充（已拍板并落地）**：Project 的行菜单顶部新增 `Open` 与 `Open With ▸`，把
> External Launchers 的生效打开方式带进一次性右键入口。详见 §14。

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
pub enum OpenDefault { Sniffed(OpenFallback), System(OpenFallback), Internal(InternalOpen) }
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

pub struct LauncherSettings { pub overrides: BTreeMap<LauncherKey, LauncherTarget> }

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
| script (.rs)、shader (.wgsl)、document (.md) | `Sniffed(Ask)` |
| texture、mesh、material、audio | `System(SystemDefault)` |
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
2. project reducer 调 `foreign_launcher`：`target = Program | SystemDefault` → `Effect::Project(ProjectEffect::Open { root, path, target })`；`Ask` → 写 `pending_ask`，不发 effect；`Internal` → 可见错误（v1 无内部视图）。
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
| 指定程序 | `.app` → `open -a`；其它直接 exec | `.exe` 直接 spawn；`.cmd/.bat` → `cmd /C` | 可执行文件直接 spawn |
| Ask 选择器 | **自绘** | **自绘** | **自绘** |
| Browse | `rfd` NSOpenPanel，选 `.app` 或可执行文件 | `rfd` IFileDialog，过滤 `.exe/.cmd/.bat` | `rfd` portal/zenity，选可执行文件 |
| 嗅探 | `.app` 固定路径优先 + 已知 bin 目录（GUI app 无 shell PATH） | PATH + `%LOCALAPPDATA%/%ProgramFiles%` 固定路径 | PATH + 固定路径 |
| detached | `open` 自身秒退；直接 exec 用 Unix double-fork/setsid | `CREATE_NO_WINDOW\|CREATE_NEW_PROCESS_GROUP` | Unix double-fork/setsid |

### 7.2 嗅探（`detect.rs`）

- 候选表是数据，顺序即优先级：Cursor / VS Code / VS Code Insiders / Zed / Windsurf / IntelliJ IDEA / Fleet / RustRover。
- 候选按平台给一组 `CandidateTarget`：`AppBundle(path)` / `Path(path)` / `Cli(name)`；按顺序检查，取第一个命中。
- macOS 先用 `/Applications`、`~/Applications` 的 bundle；再查 `/opt/homebrew/bin`、`/usr/local/bin`、`~/.local/bin`、`~/.cargo/bin` 和 `PATH`。**不假设 GUI 进程有 shell PATH**。
- Windows 先查 `%LOCALAPPDATA%`、`%ProgramFiles%` 等固定路径，再查 `PATH` + `PATHEXT`；**不依赖 `%USERNAME%` 字符串模板**。
- Linux 先查固定路径（`/usr/bin`、`/usr/local/bin`、`/snap/bin`、`/opt/...`），再查 `PATH`。
- 只做文件存在性/可执行性检查，**不再跑 `--version`**（慢、Windows 闪窗、GUI app 可能无 CLI 输出）；工作线程 `external-launchers-detect`。
- 结果只在内存；不落盘。

### 7.3 启动（`launch.rs`）

| 目标 | 实现 |
|---|---|
| `SystemDefault` | `open::that_detached(absolute)` |
| `Program` + macOS `.app`（目录且 `.app` 后缀） | `/usr/bin/open -a <bundle> -- <absolute>`；等 `open` 退出但不阻塞帧（后台 reap） |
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
- 内部预览/Inspector 打开（`Internal` 留给后续类型任务）；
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
