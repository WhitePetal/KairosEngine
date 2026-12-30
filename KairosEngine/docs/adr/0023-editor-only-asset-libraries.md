---
Status: accepted
---

# 资产库是编辑器侧领域：索引与内容分离，导入保留 GUID

> 2026-12-22 与用户确认 R1–R4。设计全文见
> [docs/plan/asset-libraries/README.md](../plan/asset-libraries/README.md)；本文记录
> 已拍板的系统级决定及其落地边界，不重复整份提案。
> 历史补充按当日实现记录。早期延期项的现状以 2026-12-30 补充和
> [实施与验收记录](../plan/asset-libraries/implementation.md)为准。

## 背景

项目需要把本地其他项目或仓库绑定为**资产库（Asset Library）**，浏览、搜索其中的
资产，并把它们导入当前项目；本地资产也可以发布回库。资产库横跨清单、索引、摘要、
依赖闭包、来源记录和三方更新，容易被误做成运行时加载的一部分：把库挂成
`AssetSource` 会让导出、cook 和离线运行都依赖库的位置，删库即断引用。另一个诱因是
「绑定库 = 复制整库」：大库（或远端库）无法承受，而真正需要的往往只是导一个材质和
它的几个依赖。

## 决策

1. **资产库是编辑器（authoring）概念。** 新增纯 domain crate
   `kairos_editor_asset_library`；它只读使用 `kairos_asset` 已公开的 `AssetGuid`、
   `AssetTypeId`、`ProjectRecord`、`ImportRecord` 等类型。`kairos_asset` 不增加资产库
   模块、索引类型或 library-aware resolver；2026-12-28 修订仅给 `ProjectRecord` 加一个
   不参与加载的可选 `library` provenance 字段，让来源随导入资产一起保存。不把库挂成
   named `AssetSource`，不把库内容扫进项目 `AssetCatalog`。绑定、浏览、导入都不形成
   运行时依赖；导入后的资产是普通项目资产。
2. **索引与内容分离。** 绑定只取**元数据快照**
   [`LibrarySnapshot`](../../kairos_editor_asset_library/src/index.rs)：清单、条目、
   `EntryDigest`、依赖边、源文件产物组、文件→字节摘要表、诊断与
   `LibraryRevision`，**没有文件字节**。`kairos.library.index` 是它的落盘形式（RON，
   顶层 `format_version = 1`）；本地目录每次扫描都从 `.meta` 和文件字节重建同一份
   索引并核对，缺索引可绑定，索引不一致或不可解析则记 `IndexStale`/`InvalidIndex`，
   `index_state = Stale`，浏览仍可用但可导入性归零。`.meta` + 内容才是权威。
   内容按需获取由 M3 的 Import 统一使用（local 目录 + Git blob 共用），绑定/搜索不下载全库。
3. **摘要冻结为版本化类型。** `EntryDigest` v1 是 BLAKE3 over：域串
   `kairos.entry-digest.v1` → 长度框的 `AssetTypeId` → content 段（tag + 32 字节：
   `Semantic` 或 `Bytes`）→ 长度框的 **canonical definition**。definition 由类型的
   editor 侧契约从**解析后的** loader/processor action 规范化得到；`.meta` 的注释、
   空白、字段顺序不影响它，路径、mtime、`ImportRecord`、`processed_info` 不参与。
   摘要文本自带算法版本（`kairos.entry-digest.v1:<hex>`）；不同版本永不互相比较
   （`UpdateVerdict::IncomparableDigestVersion`）。`SourceFamilyDigest` 覆盖源文件字节
   与完整 `ImportRecord` 的规范化内容（不含展示名 `name`）。本地
   `LibraryRevision` 取 BLAKE3(规范化清单 + 按路径排序的每个文件路径与字节摘要 +
   规范化诊断)，包含无效条目与诊断，不能只汇总有效条目。golden 值锁在
   `digest.rs` 的测试里。
4. **导入保留 GUID，碰撞不靠猜。** 本地副本与库条目同 `AssetGuid`、同 `AssetTypeId`，
   不重发 GUID、不改写 `AssetRef`。GUID 不是保证唯一的身份：`classify_import` 完整
   实现 §5.2 的碰撞矩阵（同类型同摘要无来源/本库/别库、有 base 的更新/重导入、
   无 base 的替换确认、类型冲突）；**v1 不自动分配新 GUID**。`classify_update` 实现
   三方摘要状态机：本地未改可快进、本地也改则冲突、结构变化转 Re-import、缺失与
   不同摘要版本各有独立结论——都不自动选边。
5. **绑定是两层的声明，不是 lock/镜像。** 共享绑定在项目根
   `kairos.libraries.toml`；机器本地绑定在 `Library/asset_libraries.toml`（同形
   `version = 1` TOML，`source = { type = "local" | "git", ... }`）。同一 `LibraryId`
   在两个文件或同一文件中重复是可见错误，两个声明都不生效，不按先后覆盖。绑定不写
   凭据。M1 只实现**本地目录**来源：Git 声明可以读入并列出，但明确显示未启用（M5），
   不发起网络请求。
6. **库必须自包含，本地库必须在当前项目之外。** 每个硬依赖（`DependencySpec::Asset`
   = GUID + expected type）必须在同一快照内恰好解析到一个条目且类型正确；未知
   dependency kind 解码为 `DependencySpec::Unsupported` 并阻塞该条目，不能当作
   「没有依赖」。未被类型契约声明的类型标 `not_library_safe`，不能导入/发布。
   `AssetTypeContract` 按 `AssetTypeId` 注册，返回 canonical definition、硬边与可选的
   语义内容摘要；v1 内置 `material`（shader + texture）、`audio`（audio_source）及
   无硬边的 shader/mesh/texture/audio_source/font。未来 provider/script 边作为新的
   `DependencySpec` kind 加入，不改快照或 planner 的数据形状；`ImportPlan` 落地时把
   requirement 与文件复制清单分列为两组数据（v1 requirement 为空，不预埋空字段）。
   本地库的规范路径不得落在当前项目根内（否则 `.meta` 会被项目 catalog 当成项目
   资产）；`content_root` 必须解析到库根之内，扫描不跟随 symlink，遇到即记诊断并跳过。
7. **容错扫描，不是 `AssetCatalog::load` 的别名。** 库扫描返回「条目 + 诊断 +
   可导入性」：坏 `.meta`、重复 GUID（所有副本无效）、缺文件、缺依赖/类型不符、
   `not_library_safe`、contract 失败、环等都不会让整个扫描失败。硬闭包用 visited 集
   处理环，任何成员无效则所有可达条目不可导入。项目 `AssetCatalog` 仍然 fail-fast，
   两者只共享单条记录解析和身份校验。
8. **状态机在 core，IO 在 app，界面不直接读写文件。** `kairos_editor_core::asset_libraries`
   持有绑定、快照、扫描 generation 与显式动作；`kairos_editor_app::asset_library`
   做文件 IO、后台扫描、原生目录选择器和加绑定事务。添加本地目录先校验并扫描成功，
   才写入本机绑定文件（失败不留半个绑定）；每次 Refresh 重读清单并校验 `LibraryId`
   未变。临时读不到/解析失败时保留上次成功快照并标「未更新」；只有 `LibraryId`
   不一致才丢掉旧快照，避免它冒充另一个库。`.meta` 的 loader/processor 语义不变；
   M3 已落地普通 Import、自动重名编号、导入进度条及 `.meta` 的 Library provenance；
   M4 的 Update/Publish 对本地库与 Git 远程库共用同一套接口并已落地；显式
   Re-import/Attach 及来源切换通过单独审阅确认。

## 2026-12-25 补充：本地库内嵌浏览器

与用户对齐后，`Asset Libraries` 面板的 `Entries` 文本列表由内嵌的 ProjectPanel 风格
Library Browser 取代（不是独立 Panel）：可浏览/搜索 `content_root`，可通过与
ProjectPanel 相同的 Create 表创建（成功后行内命名）、可确认后删除到系统回收站。
指针多选沿用 ProjectPanel 的 Ctrl/Cmd-click 与 Shift-click 规则（同一套共享选择
手势）；任意重命名、移动、全套键盘快捷键和文件打开仍不在本轮。

这有意修订「绑定只读、库写入只经 Publish」的约束：**仅本地目录库**可从浏览器直接写
`content_root`；Git 库的浏览器仍只读，其写入只经分支上的发布 commit。写入仍由 core 校验并分配
generation，app 在内容根上用 `project::fs` 的同一实现执行，随后重扫并写回
`kairos.library.index`（成功后 Fresh）；错误经统一的可见错误路径返回。界面仍然
不直接碰文件系统，且浏览器读的仍是 `LibrarySnapshot`，不进入 `EditorState::project`
或资产 catalog。`LibrarySnapshot` 为此增加了只供浏览的 `directories`（含空目录）；
它不进 `LibraryIndex`。每个库同时只允许一个 in-flight 扫描/文件操作：扫描期间的
Refresh、编辑与 Remove 请求会被 core 拒绝，避免同库多个 host worker 并发写同一份
index。
细节见设计 §8.6。

后续反馈修订：`IndexStale` 错误弹窗直接给 `Repair Index`，详情标题行也保留入口。
修复走新的 `RepairIndexRequested` / `AssetLibrariesEffect::RepairIndex`，和 Refresh
共用每库 `scanning` gate 与 generation，只写 `kairos.library.index`（从当前
`.meta` 和文件重建，再去掉旧索引诊断重扫）而不改内容。普通 Refresh 仍只扫描并核对，
不会擅自覆盖库中 checked-in 的索引。

## 2026-12-27 补充：ProjectPanel 跨库搜索（M2）

ProjectPanel 的工具栏新增常驻的 `Asset Libraries` 单图标切换按钮（位于搜索栏与 hidden
eye 之间，两侧有紧贴按钮背景的工具栏分割线，和 hidden-files eye 同一类方形 on/off
双图标 toggle：开=书架、关=斜杠书架；默认开，状态存在 `ProjectView::include_libraries`，
清空搜索或重开面板不重置，与 `show_hidden` 一样是运行时 view intent、不落盘）：打开且查询有有效词时，
项目结果照旧，随后按绑定顺序追加所有已绑定库快照里的匹配 entry。项目与库共用
`SearchCandidate` 与同一套查询语法；`t:` 同时接受 FileType 家族和稳定 `AssetTypeId`，
`tag:` 与裸词直接读快照里的 Tag。库搜索只读内存快照，不读盘/联网；`ContentState` 的缓存
键包含各绑定的 generation + snapshot revision 签名与开关，刷新后旧命中立即失效。未取到
快照或仍在扫描的库在结果区有状态行，无绑定时有明确提示，不假装成“没有命中”。状态栏写法
为 `N results · M in libraries`。M2 当时只做到结果展示与单击选中；M3 已补上双击
Import、右键 Import/Reveal（仅本地库）/Copy Path。

## 2026-12-27 补充：Git 远程库只读来源（M5 第一段）

Git 绑定默认写入项目共享的 `kairos.libraries.toml`（`+ ▸ Add Git Repository…`，可填
可选 branch/tag/commit）；本机绑定文件不承载默认的 Git 添加。凭据仍由 Git 自己的
SSH/credential helper 管理，拒绝把 HTTP(S) authority 中的凭据写进绑定文件。Add 先在
`Library/asset_libraries/git/` 下的暂存缓存里完成抓取与校验，确认 LibraryId 未绑定且
清单可信后才写绑定并移动缓存；失败或重复添加不留下半个绑定，也不覆盖已有库的缓存。

宿主用 Git CLI 建立裸的 blobless 缓存仓库，fetch 只拿 commit/tree，再用 `git show`
惰性取 `kairos.library.toml` 与 `kairos.library.index` 两个 blob；绑定/Refresh 不
checkout、不下载任何资产字节。`LibraryRevision` 是解析后的 commit id，默认分支、
branch、tag、commit 都可用；只在显式 Refresh 时 fetch，搜索/浏览只读内存快照。远端索引
由 `kairos_editor_asset_library::snapshot_from_index` 重新校验：不直接相信索引的
`importable`，重新检查类型契约、EntryDigest 存在性、文件/`.meta` 表、重复 GUID、依赖
闭包与 source family，并输出诊断；无效或不存在的索引作为刷新失败，不产生半可信快照。

Git 缓存（裸仓库与 `snapshot.ron`）和按摘要寻址的 blob 缓存都在
`Library/asset_libraries/` 下，已加入 `.gitignore`。Refresh 失败时保留上次成功快照并
标「未更新」；离线重启后也能从持久化的元数据快照恢复。若清单的 LibraryId 改变，则按
既有规则丢弃旧快照并清除该库缓存。Remove 删除绑定及该库的 Git 元数据缓存，不删除共享的
内容寻址 blob。按需取单个 blob 并核对 `LibraryFile.digest` 的实现已由 M3 Import 接入；
2026-12-28 起 M4 的 Update/Publish 也覆盖 Git 远程库（见下方补充），因此 Git 来源的
M5 范围已落地。示例远库为
[WhitePetal/Kairos-Harbor-Kit](https://github.com/WhitePetal/Kairos-Harbor-Kit)。

Add Git 的交互拆成两步：先输入 URL/SSH，再由后台 `git ls-remote --symref`
列出分支（默认分支置顶并标记），用户选定分支后才发起真正的绑定抓取；分支探测失败在
表单内联显示并可重试。确认 Add 时 reducer 立即生成带 token 的 `PendingLibraryAdd`
占位行并在 `Libraries` 列表中绘制动态进度条；成功时用同 token 的完成动作替换为共享
绑定，失败时 `AddGitFailed` 精确移除该占位并进入统一错误弹窗。占位行不是绑定，不参与
搜索、Refresh、编辑或 `−` 移除。为支持这两个示例共存，远程 Harbor Kit 的清单使用独立
`LibraryId`（`927a771d-16a1-4d7b-a1e7-6094bfe0bf04`），不再与本地 Harbor Kit 冲突。

2026-12-28 补充：Git 绑定在有快照时也挂载内嵌 Library Browser，但运行在只读模式。
浏览器的合成模型仍只由 `LibrarySnapshot` 投影，Git 源使用空的合成根、禁用本地缩略图；
目录树、网格、搜索、选择、隐藏文件眼睛与 Copy Path 保留。工具栏不绘制 Create 并以
`Read-only` / `read-only` 标注，右键菜单经 `BrowserMenuCapabilities` 保留文件夹 Open、
Copy Path 与导入入口，Create / Rename / Delete / Tag / Reveal / Open With / 文件 Open
均不提供。
读写入口（工具栏、右键、F2/Delete/Enter、双击文件、拖拽移动与拖出）在只读模式下
不会发出写或打开动作，而用状态栏解释只读或内容未缓存。Git 远端字节现在由 M3 Import
按闭包取回并校验；浏览器仍不能把未取回的远端内容当成已缓存文件直接预览/打开。

2026-12-28 补充：库刷新（`scanning`，本地与 Git 相同）在列表行和选中详情绘制与
pending Git add 共用实现的不定进度条。Library Browser 的文件 tooltip 与 ProjectPanel
跨库搜索结果 tooltip 增加 `Library: <名称>` 段（Tags 保留在其后）；项目自身文件与
文件夹不显示 Library 段；导入资产在自身 `.meta` 中记录来源，并在 Project 面板显示
Library 来源，但 Inspector 的来源/更新展示仍未接入。

## 2026-12-28 补充：M3 Import

普通 Import 已落地到域、core、host 和 app 级对话框：

- 纯域 `plan_import` 解析硬依赖闭包与可选 source family，检查 GUID 的类型/摘要/来源
  碰撞矩阵、目标目录与项目文件冲突（含隐藏/保护目录和大小写规则）和缺失/错类型依赖，
  输出 `ImportPlan { entries, files, origins, blockers }`；不允许普通 Import 擅自
  Attach、替换、Re-import 或 Update。
- 导入资产的 `.meta` 在其 `ProjectRecord.library` 记录 LibraryId、库名、源条目 GUID、
  base、revision、source_base；来源和更新基线随资产移动/复制，不参与加载和
  `EntryDigest`。`AlreadySatisfied` 不复制也不偷偷挂来源，同库同摘要只推进
  `.meta` 的 revision/base。
- host 在执行前重算计划并要求与确认的计划相等；随后从本地库读取或从 Git pinned commit
  取回每个闭包文件，核对 `FileDigest`，写入 `Library/asset_libraries/import-staging/`
  后以 create-new 安装、并更新已存在同库资产的 `.meta` 基线。安装或基线更新失败
  回滚本次创建的文件与目录并恢复已修改的 `.meta`；计划或项目变化返回 PlanChanged
  让用户重新确认。
- 成功导入后 app 标脏运行时 catalog 并显式请求项目重扫，以首个导入路径为 focus 选中
  并定位项目文件；删除库目录/断网不影响已复制的普通项目资产。Browser 文件菜单、
  ProjectPanel 跨库命中双击与右键 Import/Reveal/Copy Path 共用这一个对话框；按
  Unity/Tuanjie `Import Unity Package` 的交互，第一页按库内相对路径把闭包画成可展开的
  文件夹树与复选资产行，点击 Import 后再选目标目录（匹配库内容根/现有目录结构时默认
  给匹配目录），无冲突立即执行；不同 GUID 的目标路径冲突自动在项目内给导入文件和
  `.meta` 加 ` 1`、` 2` 编号，不动源 Library；同 GUID 的来源冲突仍阻塞。导入执行
  期间弹窗显示文件进度条与计数，本地和 Git 来源共用。

2026-12-28 后续：导入资产与源 Library 条目是同一个资产。来源写在资产自己的
`.meta`（`ProjectRecord.library`），boot 时从 `AssetCatalog` 读取；来源只在导入
staging 时写入。跨库搜索结果不再出现重复的 Library 命中，
保留项目文件自身，并用其 `.meta` 来源显示 Library badge、
tooltip 和状态栏来源；双击打开项目文件。导入完成后的焦点重扫选中并定位该文件。

仍然未实现的是显式 Attach/Re-import/替换流程及 Inspector 中的来源/更新状态展示。

## 2026-12-28 补充：M4 Update / Publish（本地库）

- 纯域新增 `plan_update`：从项目 `.meta` 的 Library origin（base/revision/source_base）
  与库快照按 GUID 做三方比较；先比类型、契约依赖边与已导入 source family 的结构，
  结构变化、摘要版本不可比或库条目不可用都输出 `NeedsReimport` / 独立结论，原地
  Update 不会猜新路径、改 loader 或改 GUID。冲突必须由用户选择 **Take Library /
  Keep Local / Save Local Copy + Take Library**；库中消失的 GUID 可 **Clear Origin**
  保留项目文件；本地缺失与仅本地改动不被自动覆盖。
- 本地库详情标题提供 **Check for Updates…**（Project 面板的逐资产入口尚未接入）。
  宿主执行前重新扫描库并重算计划；项目或库在审阅后变化会返回新计划。快进与
  Take Library 在资产**当前项目路径**替换资产值和 `.meta` 定义并推进 base；
  Keep Local / Converged 只推进 base；Save Local Copy 先写新 GUID、无 provenance、
  不改现有 `AssetRef` 的本地副本。所有写入走回滚日志，失败不留混合状态。
- 纯域新增 `plan_publish`：Project 面板右键 **Publish to Asset Library…** 收集硬依赖
  闭包与 source family 块，按公共源目录映射到所选本地库 content root；目标库无该
  GUID 则新增，同 GUID 同类型不同摘要/source family 则更新库中**已有**路径，同摘要
  no-op，同 GUID 换类型或目标路径被占则阻塞。发布对话框显示闭包、路径映射与
  New/Update/Unchanged，目标库与 content-root 下目录可改，Preview 后才能 Publish。
- 宿主重新扫描目标库并核对计划，写入库的 `.meta` 剥除 `project.library` provenance；
  成功后重新生成 `kairos.library.index`、得到 Fresh 快照并把项目 `.meta` 的 base /
  revision 推进到这次发布。库文件、索引与项目 `.meta` 在同一回滚日志内；项目在
  发布期间再次变化会回滚并返回新计划。
- 本轮仍不含：显式 Re-import/Attach/替换确认入口（结构变化仅识别并阻塞）、Git
  发布/推送与分支可写判定（已在下方补充中接入）、管理器的 Publish to… 入口、
  Inspector 的来源/更新状态。

## 2026-12-28 补充：Git 远程库 M4 Update / Publish

远程库不再另起一套流程：`plan_update` / `plan_publish`、core 的 action/effect、
Check for Updates / Publish to Asset Library 对话框和项目 `.meta` 的 base/revision
推进全部沿用本地库的同一套接口；宿主只按 `LibrarySource` 选择内容读取与写入方式。

- **Update** 以当前快照规划；执行前重新 fetch 绑定引用并比对 revision，变化则返回
  `PlanChanged` 与新快照。快进/Take Library 按固定 commit 取所需资产与 `.meta` blob，
  逐文件核对快照摘要，再在项目当前路径写入并推进 `.meta`；Keep Local / Converged
  / Clear Origin 语义与本地库一致。loader 种类比对只读摘要缓存，必要时再按需取
  `.meta` blob，不改变 Update 的结构判定。
- **Publish** 以目标快照为 base，执行前 fetch 一次确认远端未移动。只有绑定引用是
  **分支**（或省略引用时远端默认分支）才可写；tag/commit 绑定返回可见的只读错误。
  发布在裸缓存仓库里用临时 index + `commit-tree` 创建一个正常 commit：替换发布的
  文件、剥除 `.meta` 的 `project.library`、重建并校验 `kairos.library.index`，其他
  tree 条目不动。提交信息由计划自动生成，并在对话框中可编辑。
- push 只到绑定声明的分支，关闭 `push.force`、绝不 force。非 fast-forward、受保护
  分支、凭证失败都在 push 阶段成为可见错误；此时远端、快照和项目 `.meta` 都不前进，
  失败 commit 只留在缓存里，不进快照/搜索，重试需要重新 fetch 后重出计划。成功后
  新 commit 即 `LibraryRevision`，新快照被缓存；另一个项目 Refresh 后仍需显式
  Check for Updates，不会自动覆盖。
- Git 库的内嵌浏览器仍为只读；直接创建/删除/重命名库内条目仍只对本地目录开放。
  发布对话框的目标库列表同时列出本地库与可写 Git 库（Git 标注），并提示会创建
  commit 并 fast-forward push。
- 仍未接入：显式 Re-import/Attach/替换确认入口、管理器的 Publish to… 入口、
  Inspector 的来源/更新状态。自动创建 PR 不在 v1。

## 2026-12-30 补充

### 内容、来源与提交边界

- 本地和 Git 取回内容时共用身份、类型、加载动作、依赖与摘要校验。Keep Local 和
  Converged 也先核对本轮承认的库版本，再推进基线。重新生成索引时只保留内容诊断，
  旧索引本身的过期及解析错误只存在于扫描结果。
- 同源产物按已导入组一起审阅。更新保留项目标签，重新预览时审阅事实变化的行重选。
  同 GUID 多个库内路径会阻止清除来源。编辑器可以从留存的侧车恢复缺失文件，
  运行时目录仍严格检查实际文件。
- 发布保留外库来源，逐项显示将写入的基线。已推送而项目侧车未更新的操作可以在
  重启后按 revision 恢复。普通本地事务支持遇错回滚，进程崩溃时不保证跨文件原子性。

### 2026-12-30 结构变化与来源冲突

- 更新列表提供显式 Re-import，重用导入计划器。授权限于已审阅的资产和同源产物组，
  已有成员保留项目路径。硬依赖仍按普通碰撞规则检查，新增文件单独预览落点。
- 导入预览提供显式 Attach、保留或切换来源、另存副本后替换。切换来源会终止原库的
  更新关系，单独确认后生效。替换只给用户选择保留的本地副本分配新 GUID，既有
  `AssetRef` 和库内 GUID 不变。取消不写入。详见[分阶段验收记录](../plan/asset-libraries/implementation.md)。

### 2026-12-30 逐资产检查与发布入口

- Project 和 Inspector 以 GUID 请求检查，按已导入的源文件组扩展范围。预览和提交共用
  有范围的更新计划，选中条目失去来源时阻塞。管理器可继续检查整库。
- Inspector 展示项目来源与最近显式检查结果。项目树、来源映射或快照变化后旧结果失效。
- 管理器将 Project 选区提交给当前库的发布预览，沿用同一套 Git 分支检查与用户确认。

### 2026-12-30 已有目录初始化

- 管理器提供 Initialize as Library。复用扫描器做只读预览，列出拟生成的清单、索引和诊断。
  身份歧义或扫描不完整阻止提交。确认时重新核对预览，目录中的资产和侧车保持原样。
- 仅新建清单和索引，复查索引后建立本机绑定。绑定失败回滚本次新文件。

## 考虑过的替代

- **把库挂成 named `AssetSource` 并直接引用**：运行时、导出、cook 都会依赖库路径，
  删除/断网即断引用；否定。
- **绑定就 clone/镜像整库**：几十 TB 的企业库不可用；且索引与内容本来只需要分离，
  按摘要取闭包即可。
- **导入时重发新 GUID 并改写 `AssetRef`**：拆散谱系、更新和移动都要批量改写引用；
  保留 GUID 才能让现有引用原样解析。碰撞按矩阵阻塞，不静默改号。
- **用文件哈希 + mtime 做更新判断**：mtime 不可靠，纯字节也不含 loader 定义；改为
  content + 解析后 definition 的 `EntryDigest`。
- **直接拿 `AssetCatalog::load` 做库扫描**：它遇一个问题整次失败，无法给出条目级
  诊断与部分浏览。新增容错扫描，不改它的 fail-fast 语义。

## 后果

- `Cargo.toml` 新增 workspace 成员 `kairos_editor_asset_library`；app、core、component
  各加一个单向依赖（domain/material 既有方向不变）。2026-12-28 修订：`kairos_asset`
  的 `ProjectRecord` 增加可选 `library: Option<LibraryProvenance>` 字段（不抬
  `format_version`），用于随资产保存来源；`AssetMeta` 的加载动作、`AssetRef`、
  `ProjectAssetResolver` 和运行时加载链不变。
- 新管理面板 `Assets ▸ Asset Libraries…`：单列可选列表（`+` / `−` 贴在列表右下角，
  同一共享 List 控件的页脚样式；`+` 菜单直接是 `Add Local Library…` / `Create Local
  Library…`，两项用分隔线隔开，`−` 只解除选中绑定），下方是
  选中库的来源/scope、LibraryId、revision、条目/可导入计数、诊断与可折叠条目；
  `Refresh` 在详情里。`Create Local Library…` 在用户选定的父目录下以库名新建文件夹，
  写 manifest、空索引、`res` 内容根、`scripts/` 和作为默认 `icon.png` 的引擎图标，
  再自动写本机绑定；不复制引擎工程。库列表和详情都显示 manifest 的 `icon`（相对库根，
  可选），缺失时回退引擎图标。绑定文件问题、操作失败和扫描/索引错误都通过模态错误弹窗
  报告，确认后在错误仍存在期间不再重复弹出。绑定与扫描在 boot 进入 inbox；扫描完成按
  generation 合并。
- M0 契约、M1 本地库/绑定、本地库内嵌浏览器、文件 Tag、M2 ProjectPanel 跨库搜索、
  M3 Import（本地与 Git 来源）、M4 Update/Publish（本地与 Git 远程库）与 Git 来源
  （M5：绑定/刷新/离线缓存/按需取 blob/分支 commit 与 fast-forward push）已落地；
  已接入显式 Re-import、Attach、来源切换和替换确认。已有目录可通过
  `Initialize as Library…` 预览后建库。
- ADR 0021/0022 的资产身份、`AssetRef` 与单一 `.meta` 模型保持有效；本决定加的是
  编辑器侧的发现/导入来源，运行时资产模型只多了一个不参与加载的身份旁注字段。
