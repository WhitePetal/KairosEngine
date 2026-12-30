# Asset Libraries（资产库）设计

[分阶段实施与验收记录](implementation.md)

> **状态**：已拍板（2026-12-22，见 ADR 0023）；设计 v2 按第一轮反馈修订。
>
> **跨库搜索（M2，2026-12-27 已落地）**：ProjectPanel 的工具栏新增常驻的
> **`Asset Libraries`** 单图标切换按钮（位于搜索栏与 hidden eye 之间，两侧有紧贴按钮
> 背景的工具栏分割线，和 hidden-files eye 同款方形 on/off 双图标 toggle：开=书架、
> 关=斜杠书架；默认开，状态存在
> `ProjectView::include_libraries`，随面板关闭/重开保留，运行时态不落盘，只在有有效
> 搜索词且有已绑定库时生效）。打开后
> 项目命中仍在先，随后按绑定顺序追加所有已绑定库快照中匹配的 **entry**，每条带库名
> badge 与文件类型图标；项目四个 SearchScope 仍只筛项目结果。项目与库共用同一套
> `SearchCandidate` 和查询语法（裸词、`/` 相对路径、`-`、`t:`、`p:`、`tag:`，裸词也
> 匹配 Tag），`t:` 同时接受 FileType 家族与稳定 `AssetTypeId`。库搜索只读内存快照，
> 不读盘或联网。缓存按绑定顺序比较快照实例，同时跟踪搜索开关和项目来源映射版本。
> 更换实例即重建命中，刷新状态单独展示。首次加载失败显示原因，有旧快照时标明缓存结果。
> 无绑定时提示未绑定。状态栏写 `N results · M in libraries`（N 为总数）。当前库结果
> 支持单击选中并高亮（不进入项目树/项目选择）；M3 Import 已接上双击 Import、右键
> Import/Reveal/Copy Path（Reveal 仅本地库；远端未取回内容不假装有本地路径）。落点见
> §8.1–§8.3、§9 与 §11 的 M2/M3。
>
> **Import（M3，2026-12-28 已落地）**：纯域 `plan_import` 从快照解析硬依赖闭包与可选
> source family，校验 GUID 碰撞矩阵、目标路径映射和已有路径冲突，输出 `ImportPlan`
> （entries/files/origins/blockers）。宿主执行前重新规划校验，按需读取本地库文件或
> Git 固定 commit blob，逐文件校验 `FileDigest`，先写入 `Library/asset_libraries/
> staging/`，核对复用项和新增 GUID 后安装，新文件禁止覆盖。失败时回滚已安装文件和已修改的 `.meta`。
> 每个导入资产自身的 `.meta` 项目记录写入完整 Library 来源与更新基线（LibraryId、库名、
> 源条目 GUID、base、revision、source_base；不再另建 `kairos.library-imports.toml`）。
> 对话框采用
> Unity/Tuanjie `Import Unity Package` 式流程：第一页面板按库内相对路径把闭包展示为
> 可展开的文件夹树与带复选框的资产行（硬依赖锁定勾选，入口资产可取消，source family
> 可整体开关），点击 Import 后才弹出目标目录选择；项目已有库 `content_root` 同名目录
> 或对应闭包目录结构时默认匹配该目录。导入后项目文件就是唯一的资产条目：ProjectPanel
> 跨库搜索不再重复显示 Library 结果，项目行用自身 `.meta` 的来源显示库名 badge、tooltip
> 和状态栏来源；导入完成重扫后默认选中并定位到该文件。
> 导入执行期间弹窗显示进度条和已取回/已暂存的文件数。目标路径冲突（不同 GUID 的
> 同名文件）由导入自动在项目内给文件和对应 `.meta` 加 ` 1`、` 2` 等编号，不改源
> Library，也不改远程库。同 GUID 碰撞按 §5.2 提供显式选择，未解决的冲突阻塞提交。
> Browser 文件菜单与 ProjectPanel 跨库搜索命中双击/右键都能打开。普通 Import 遇到同 GUID 的版本冲突时按矩阵阻塞。
> 已有来源的资产可从 Check for Updates 选择内容更新或显式 Re-import。
>
> **Update / Publish（M4，本地与 Git 远程库，2026-12-28 已落地）**：纯域新增 `plan_update`
> 与 `plan_publish`。Update 从项目自身 `.meta` 的 Library origin 读取 base/revision，
> 读取当前本地 EntryDigest 与契约依赖边，按三方摘要矩阵输出快进、仅本地改动、已收敛、
> 冲突、库中消失、本地缺失、结构变化（类型/依赖边/已导入 source family 变化，
> `NeedsReimport`）与摘要版本不可比；`NeedsReimport` 不被原地猜测路径或改写 loader。
> 本地库详情标题的 **Check for Updates…** 打开更新对话框：冲突必须显式选择
> **Take Library / Keep Local / Save Local Copy + Take Library**，库中消失的条目可
> **Clear Origin**；快进按资产当前项目路径替换内容与 `.meta` 定义并推进 base，
> Keep Local / 已收敛只推进 base。宿主执行前重新扫描库并重算计划，项目或库在审阅后
> 变化会返回新计划；所有写入带回滚日志，Save Local Copy 生成新 GUID、清 provenance
> 的本地副本且不改现有 AssetRef。
>
> **Re-import** 从可用的结构变化行点击 **Review Re-import…** 进入。
> **Choose Folder…** 只改新文件落点，确认前可查看源文件和目标文件路径、原位替换与复用项。
> 点击 **Re-import** 后整体提交，成功后重新检查更新。取消返回原更新列表。
>
> **Attach 与切换来源** 在导入预览里逐项选择。内容相同且无来源时可选择
> **Attach to library**，来源不同可选择 **Keep current source** 或 **Switch source**。
> 内容不同且无本库基线时选择 **Save local copy and replace**，预览会列出副本路径。
> **Confirm** 提交本次选择，**Cancel** 放弃整次导入。
>
> **逐资产检查** 可从 Project 单个项目文件的右键菜单或 Inspector 发起。检查包含已导入
> 的同源产物组。管理器的 **Check for Updates…** 保留全库范围。
>
> Publish 从 Project 面板右键 **Publish to Asset Library…** 或库详情的
> **Publish Selection…** 进入。后者向当前库发布 Project 的选区。收集硬依赖闭包与
> source family 块，按公共源目录映射到所选本地库的 content root 下；目标库没有该 GUID
> 则新增，同 GUID 同类型不同摘要（或 source family 变化）更新库中**已有**路径，
> 同摘要为 no-op，同 GUID 换类型/目标路径被其他条目占用则阻塞。发布对话框显示闭包、
> 路径映射、New/Update/Unchanged 与目标库/目录选择（Preview 后才可 Publish）。宿主
> 重新扫描目标库并核对计划，写入库的 `.meta` 会剥除 `project.library` provenance，
> 成功后重新生成 `kairos.library.index`、得到 Fresh 快照并按 §7.2 逐项处理项目来源。
> 本地库文件和项目 `.meta` 写入共用回滚日志。
>
> 2026-12-28 补充：同一套 core action/effect、纯计划与对话框也覆盖 Git 远程库。
> **Check for Updates…** 对 Git 快照工作，执行前重新 fetch 绑定引用并比对 revision；
> 闭包内容按固定 commit 取 blob 并逐文件校验摘要。**Publish** 只对分支绑定可写
> （tag/commit 绑定仍只读）：在缓存裸库中用临时 index 在已审阅 commit 上创建一个新
> commit，只写入发布的文件与重建的 `kairos.library.index`，commit message 由计划自动
> 生成且可编辑；只接受 fast-forward push，绝不 force。push 被拒/远端已移动时，远端与
> 项目 `.meta` 都不前进，需重新 fetch 后出计划。成功后新 commit 成为 revision，另一个
> 项目 Refresh 后可见且仍需显式 Check for Updates。Git 库的内嵌浏览器仍保持只读。
>
> **Git 远程库只读来源（M5 第一段，2026-12-27 已落地）**：`Add Git Repository…` 以
> 项目共享绑定写入 `kairos.libraries.toml`。绑定/Refresh 通过裸的 blobless Git 缓存
> 仓库只取 `kairos.library.toml` 与 `kairos.library.index`，不 checkout、不拉资产内容；
> 远端索引由纯域 `snapshot_from_index` 重新检查类型契约、digest、文件记录、依赖闭包、
> GUID 与 source family，不直接相信索引里的 `importable`。`LibraryRevision` 是解析后的
> commit；默认取远端默认分支，`reference` 可钉 branch/tag/commit。缓存位于
> `Library/asset_libraries/git/<LibraryId>/`（已忽略），刷新失败或重启离线时回退到上次
> 成功快照并标「未更新」；同一 `LibraryId` 的清单变化仍按 `IdentityMismatch` 丢弃旧快照。
> 内容取回按固定 commit 只取所需单个 blob，按索引的文件摘要校验后进入
> `Library/asset_libraries/blobs/<digest>`，已接入 M3 Import。Git 库的 M4
> Update/Publish 与本地库共用同一套计划/执行接口：Update 走固定 commit 内容读取，
> Publish 只对分支绑定创建 commit 并 fast-forward push。
> 2026-12-28 起，快照可用的 Git 库也显示只读 Library Browser：目录树、网格、搜索、
> 选择、隐藏文件眼睛与 Copy Path 可用；工具栏不画 Create，右键菜单不提供
> Create/Rename/Delete/Tag/Reveal/Open With 与文件 Open，拖拽移动/拖出以及快捷键
> 重命名/删除/打开都被禁用并说明原因。未取回的远端内容不能在浏览器打开。
> 刷新期间（本地与 Git 库）在库列表行和详情状态行绘制与 pending add 相同的动态
> 进度条。Browser 内文件的 tooltip 与 ProjectPanel 跨库搜索命中的 tooltip 均以
> `Library: <名称>` 标出所属库，原有 Tags 小节保留在空行之后。
> 右键 Import 已接入远端只读 Browser：文件菜单保留 Import to Project… 与 Copy Path，
> 导入时按需取回闭包 blob 并校验，不把远端内容变成可本地打开的缓存文件。
> 示例远库：[WhitePetal/Kairos-Harbor-Kit](https://github.com/WhitePetal/Kairos-Harbor-Kit)。
> 添加流程是两步：先填 URL（含 SSH），后台 `git ls-remote` 取分支后选择分支再确认；
> 点击 Add 后 `Libraries` 列表立即出现带动态进度条的占位条目，成功替换为真实库、
> 失败移除并通过统一错误弹窗说明原因。占位条目不是绑定，不进入搜索或可编辑状态。
> 2026-12-27 修订：示例远库使用独立的 `LibraryId`
> （`927a771d-16a1-4d7b-a1e7-6094bfe0bf04`），可与本地 Harbor Kit 同时绑定。
>
> **本地库浏览器（2026-12-25，已落地）**：`Asset Libraries` 面板的 `Entries` 文本列表
> 已替换为**内嵌的 ProjectPanel 风格 Library Browser**，不新增独立 Panel。按与用户
> 对齐的范围，本轮做浏览、查找、创建、删除：搜索沿用 ProjectPanel 的语法与控件，
> 创建来自同一张文件类型 Create 表（含模板与创建后行内命名），删除沿用确认框、系统
> 回收站与 `.meta` 伴生规则。仅本地目录库可直接编辑；写入 `content_root` 后重扫并重写
> `kairos.library.index`。Git 库的浏览器仍为只读（发布/更新走 M4 计划与提交）；指针多选沿用 ProjectPanel 的 Ctrl/Cmd-click
> 与 Shift-click 规则；任意重命名、移动、全套快捷键和文件打开不在本轮。细节见
> [§8.6](#86-本地库内嵌浏览器2026-12-25-已落地)。
>
> **文件 Tag（2026-12-25，已落地）**：`.meta` 顶层可以带层级 Tag；ProjectPanel
> 合并当前项目与已绑定库的 Tag 列表，Library Browser 只读当前库的快照 Tag。
> Tag 索引是派生的内存数据，Tag 编辑不改变 `EntryDigest`。设计和落点见
> [docs/plan/file-tags/README.md](../file-tags/README.md)。ProjectPanel 的跨库搜索
> 已接入，库结果沿用 `tag:` 与裸词的 Tag 匹配。
>
> **本轮修订**：① 不再要求整库镜像——索引与内容分离，远端只取元数据索引，导入时按闭包
> 取内容；② 硬依赖闭包默认完整、一键导，只有库声明的可选内容才可裁；③ 明确 GUID
> 碰撞不能假定「不存在」，按导入冲突处理；④ 资产库域移出 `kairos_asset`，进独立的
> editor crate；2026-12-28 进一步修订为把来源和更新基线写进导入资产自己的 `.meta` 项目记录，并移除独立账本；⑤ 为避免与 Blender Link 混淆，原 `LibraryLink`
> 改称 `LibraryBinding`（资产库绑定），「链接资产库」一律叫「绑定资产库」。
>
> **进展（2026-12-25）**：R1–R4 已拍板，系统级决定见
> [ADR 0023](../../adr/0023-editor-only-asset-libraries.md)。已落地 **M0 契约冻结**与
> **M1 本地库与绑定**：`kairos_editor_asset_library`（摘要/依赖契约/碰撞与更新状态机）、
> 本地目录容错扫描 + 索引核对、共享/本机绑定文件。管理器（`Assets ▸ Asset
> Libraries…`）是 Blender 式的单列可选列表 + 选中项详情，详情底部为内嵌的
> ProjectPanel 风格 Library Browser（2026-12-25 起，见 §8.6）；`+` / `−` 是贴在列表
> 右下角的两个相邻格子（同共享 List 控件），
> `+` 菜单含 `Add Local Library…` / `Add Git Repository…` / `Create Local Library…`
> / `Initialize as Library…`，
> `−` 只解除选中绑定；
> 绑定文件的读取问题、操作失败和扫描/索引错误用同一个明确的模态弹窗报告，不再在面板
> 里塞警告行（输入框的即时校验仍在表单字段下）。
> Refresh 在详情里。`Create Local Library…` 输入名称后选一个父目录，自动建
> `<父目录>/<名称>/`（manifest、空索引、`res` 内容根、`scripts/`、默认的引擎图标
> `icon.png`）并建立本机绑定；不复制引擎工程。库的 `icon` 可选字段（相对库根）用于
> 列表和详情的图标，缺失时回退引擎图标。M3 Import（本地与 Git 来源）与 M4
> Update/Publish（本地与 Git 远程库）已落地。已有目录可经过预览、确认初始化为库（§3.2）。
>
> **本地示例库**：仓库根的
> [`asset-libraries/harbor-kit/`](../../../../asset-libraries/harbor-kit/README.md)
> 是手动测试/调试 Asset Libraries 的小型本地库（11 条可导入条目 + 1 个
> source family，索引 Fresh），通过项目共享绑定 `kairos.libraries.toml`
> 的 `../asset-libraries/harbor-kit` 接入。改库内容后用它的 README 中的
> `regenerate_example_library_index` 测试重建索引。远程示例库是
> [WhitePetal/Kairos-Harbor-Kit](https://github.com/WhitePetal/Kairos-Harbor-Kit)；
> 它使用独立 `LibraryId`，可与本地示例同时绑定。
>
> **第三轮补充**：v1 仍不做代码模块 / Prefab 脚本组件，但把它们要用的依赖边、versioned
> index、provider requirement 等扩展缝留在 §10.2；不预埋空实现。
>
> 需求：把本地其他项目/仓库绑定为当前项目的资产库，也支持远程仓库/服务；Project Panel
> 可以开启「带资产库搜索」；库里的资产可以导入当前项目；本地资产可以上传并更新到资产库。
>
> 关联：[ADR 0021](../../adr/0021-project-asset-records-and-references.md)、
> [ADR 0022](../../adr/0022-single-meta-and-runtime-artifacts.md)、
> [ProjectPanel 搜索](../project-panel/content-toolbar.md)。
> 参考：[Blender Manual — Asset Libraries](https://docs.blender.org/manual/en/latest/editors/preferences/asset_libraries.html)。

---

## 0. 结论

| 问题 | 答案 |
|---|---|
| 资产库是仓库还是服务？ | **资产库是一种仓库格式**，不是一个必须启动的服务。v1 支持本地目录和 Git 仓库；以后可以有可选的远程服务，但它只是同一个索引/内容接口的另一种来源。 |
| **必须整库镜像到本地吗？** | **不。** 绑定只取小的**元数据索引**；搜索/浏览/出计划都只看它。真正导入时才按闭包取需要的文件；取回的按摘要缓存，可淘汰，不是全量镜像。Git 用部分读取拿索引和所需文件，不要求完整 checkout。 |
| 「绑定资产库」是什么？ | 项目里的一条声明：把某个库作为资产发现、搜索和导入的来源。它不把库资产复制进当前项目，也不形成 runtime 依赖。它和 Blender 的 Link 无关。2026-12-25 起，**本地目录库**的 `content_root` 可经 Asset Libraries 的内嵌浏览器直接创建/删除条目；Git 库的浏览器仍只读（§8.6），远程更新/发布走 M4 的同一套计划与提交接口。 |
| 资产怎么导入？ | 选中库条目 → 自动收集其完整硬依赖闭包 → 在文件夹树中确认要带进去的资产 → 选项目里的目标目录 → 按库内相对路径保留结构复制进来。**GUID、类型和加载定义不变**，所以现有 `AssetRef` 直接能解析。来源和更新基线在导入时直接写入资产自身 `.meta` 的 `project.library`；同名路径冲突时自动在项目内加 ` 1`、` 2` 编号，不修改源库。默认是一键完整导入；可选内容才可裁。 |
| 本地资产怎么上传？ | 发布（Publish）把所选资产的闭包复制进库、保留 GUID、写 `.meta`、重新生成库索引，并产生一个新库版本；Git 库可以提交并推送。 |
| 库里改了，本地怎么办？ | **不自动更新**。用「基线 / 本地 / 库」三方比较：只有本地没改的才能快进；本地也改了就是冲突，必须让人选「保留本地 / 采用库 / 保留本地为新资产再采用库」。 |
| 开启库搜索后怎么显示？ | 库条目不进入项目树，作为另一组 `SearchHit` 出现在 Content 里，带库名，可点「导入」。搜索只在已取回的本地索引上进行，不在每次敲键时访问网络。 |

**v1 明确不做 Blender 的 Link（活的只读引用）。** Blender 的 Asset Library 同时支持 Append（拷贝）
和 Link（保留对原库的只读引用，源变更会反映到使用处）。本设计只做 Append 语义的 **Import**：
运行时不认识资产库，导出、cook、离线运行都不会引入库路径。若将来确实需要活的引用，
它是一件需要重开的设计，而不是这个模型的自然延伸。见 §10。

**两个「链接」不是一件事**：本文的 `LibraryBinding`（绑定资产库）只是「这个项目知道
有这个库，可以浏览/搜索/导入」；Blender 的 Link 是「场景里用的资产本体一直引用原库」。
前者是绑定，后者本设计 v1 不做；以后说 Link 只指后者。

**词义先钉死**：项目根下的 `Library/` 是引擎派生物目录（imported_assets、日志、
editor_layout……），和「资产库（Asset Library）」毫无关系。UI 里新增的功能一律写全称
**Asset Libraries**；本文中的「库」只指外部资产库。

---

## 1. 当前模型里已经有的支撑

| 现有事实 | 对设计的后果 |
|---|---|
| 每个项目资产有一个持久 **AssetGuid** + 稳定的 **AssetTypeId**，都在单个 `<file>.meta` 的 `project` 字段里。 | 库资产也用同一套记录，不需要新身份体系。 |
| **AssetRef 只存 GUID**；`AssetCatalog` 从项目记录重建，`ProjectAssetResolver` 把 GUID 解析为当前加载路径。 | **导入只要保留 GUID 和记录，就能被同一个 catalog / resolver 解析**，不用改 `AssetRef`、不用加运行时资产源。 |
| catalog 是全项目唯一的身份表；重复 GUID、类型不一致、文件缺失都会报错。 | 库不是第二个项目 catalog；跨库同名不会合并。导入计划必须在真正碰磁盘之前发现冲突，绝不能把重复 GUID 写进项目。 |
| 运行时路径相对进程工作目录（默认 source），也已有 named `AssetSource`。 | **不要**把资产库挂成 named source：那会让运行时、导出、cook 都依赖库的位置，违背「库是导入源」。 |
| Project Panel 的搜索是纯函数：一棵 `ProjectTree` → `Vec<NodeId>`；按文件名、相对路径、`FileType` 匹配；四个 `SearchScope` 只描述项目里的目录。 | 库条目的路径、目录不在项目树里，**不能伪造 `NodeId` 塞进树**。需要独立的库结果类型和候选字段抽象；现有四个 scope 的语义不改。 |
| 导入有 ImportRecord / source file / sub-asset，还有加载时才记录的 loader dependency（按路径）。 | 导入不是「拷一个文件」：可声明的 `AssetRef` 闭包要带全；source family 是可选块，选就整组；只有路径的 loader/process 依赖 v1 不入库（类型须给出声明，否则标 `not_library_safe`）。 |
| 现有 `Fingerprint` 是资产语义值的摘要，不是文件哈希。 | 更新判断要用「条目摘要」（内容 + loader/process 定义）；不能只看 mtime 或字节。见 §6。 |
| 机器本地的编辑器状态放 `Library/`（如 `editor_layout.toml`），项目共享数据在仓库内。 | 共享的库绑定放项目根下；本机绝对路径这类信息只放 `Library/`。 |

现有模型里**不需要改**的：`AssetRef` 的序列化、`AssetServer` 的解析缝、
`ProjectAssetResolver` 的接口、运行时加载链路、`.meta` 的 loader/processor 语义、
project catalog 的路径无关性。

**Asset Library 的发现、绑定、索引和更新规则是编辑器（authoring）能力，不属于运行时
加载领域。** 为了让导入资产带着来源移动/复制/展示，`ProjectRecord` 只增加一个不影响
加载、身份或 `EntryDigest` 的可选 `library` provenance 字段（LibraryId 文本、库名、
源条目 GUID）；不增加 `kairos_asset` 的资产库模块或运行时依赖。资产库的领域类型、索引、
计划仍在 editor-only crate（`kairos_editor_asset_library`）。运行时加载链不知道
「资产库」这个词，也不会访问库。代码落点见 §9。

---

## 2. 术语与模型

### 2.1 术语

**AssetLibrary（资产库）**：
一个带 `kairos.library.toml` 清单的目录（或它的 Git 快照），里面的资产使用 Kairos 的
`.meta` 项目记录。它是发现/导入来源，不是当前项目的一部分；本地目录库的
`content_root` 可由内嵌浏览器直接编辑，Git 库的浏览器仍是只读来源（§8.6），远程更新/发布走 M4 的同一套计划与提交接口。它还可以带一份
`kairos.library.index`——由发布者生成的元数据索引，供远端只取「有什么」而不取文件。
*避免*：把项目根的 `Library/` 叫作资产库；把库叫作「项目」。

**LibraryId**：
资产库的身份，来自清单的自建 UUID。库换路径、换 Git URL 后身份不变；同一 ID 是同一个
更新通道。它是库的身份，不是其中任何资产的身份。

**LibraryBinding（资产库绑定，原 `LibraryLink`）**：
当前项目对某个库的引用声明：`(LibraryId, source, shared/local)`。绑定只是「知道这个库
存在」；本身不把资产复制进当前项目，不产生 runtime 依赖。它和 Blender 的 Link
（资产本体引用原库）不是一件事。

**LibrarySnapshot（资产库快照）**：
某一版库的不可变**元数据**：`LibraryId`、`LibraryRevision`、清单、可见条目（含
`AssetTypeId`、路径、`EntryDigest`、依赖边、源文件产物组）和诊断。它**不包含文件
字节**。远端链接只取这份快照，搜索和 Plan 只读它；文件字节是 content，按摘要按需取。
序列化形式就是 `kairos.library.index`。

**Library content（库内容）**：
索引引用的真实文件字节，按 `(revision, path)` 取、按摘要校验；只在导入闭包或预览需要
时取回。取回后进本机内容缓存，可淘汰。缓存不是镜像，不承诺库内全部文件都在本地。

**LibraryRevision（库版本）**：
快照的版本。Git 库是解析后的 commit；本地目录由清单、索引和诊断的内容摘要派生。
它只用于「找更新」和显示，不写进 `AssetRef`。

**LibraryEntry（库条目）**：
快照中一个有 `project.asset` 的项目资产。身份是 `(LibraryId, AssetGuid)`，带稳定类型、
库内相对路径和条目摘要。源文件不是条目，但可以是某条目的闭包成员。

**Import（导入）**：
把选中条目及其完整硬依赖闭包复制进当前项目。本地副本与库条目**同 GUID、同类型**。
默认是一键完整闭包；v1 可选块只有源文件产物组。导入是快照，不是订阅。

**LibraryProvenance / LibraryOrigin（库来源记录）**：
导入资产自己的 `.meta` 里 `project.library` 记录其 LibraryId、库名和源条目 GUID；
同时保存更新所需基线 base、revision、source_base。它随资产 `.meta` 移动/复制，
是唯一的来源和更新基线记录；旧的独立 `kairos.library-imports.toml` 已删除。

**Publish（发布）**：
把当前项目资产的闭包写进某个资产库，保留 GUID，重新生成索引，产生新的 `LibraryRevision`。

**Update（更新）**：
用户发起的一次显式三方合并：base（上次同步的库条目摘要）、local（当前项目里的
摘要）、current（库当前快照里的摘要）。三方见 §6。

### 2.2 关系

```
AssetLibrary ── has ──> LibrarySnapshot（元数据：条目、摘要、依赖；无文件字节）
      ▲                         │
      │ publish                 │ import：读索引 → 只取闭包内容 → 按摘要校验 → 复制
      │                         ▼
Project ── LibraryBinding ──> Library content（按需取回，本机缓存，可淘汰）
   │
   └── ProjectAsset（file + .meta，其中 project.library 记来源与 base/revision）
                                                                       （从不读 AssetLibrary）
```

### 2.3 不变量

1. **绑定和搜索不改项目资产，也不要求整库镜像。** 绑定/刷新只换元数据快照；只有显式的
   Import / Update / Publish 才写项目资产。内容只按闭包取。
2. **导入保留身份。** 导入副本的 `AssetGuid`、`AssetTypeId` 与库条目相同；不重发 GUID，
   不重写 `AssetRef`。所以导入后移动/改名也不影响已有引用。**检测到 GUID 冲突时不静默
   合并、不覆盖，按 §5.2 的矩阵处理**（UUID 不保证不会撞）。
3. **GUID 是谱系身份，不是内容版本。** 同一 GUID 可以在不同项目、不同库版本里有不同
   内容；内容差异由摘要表达，不是新 GUID。一个项目内仍只能有一份该 GUID。
4. **运行时不认识资产库。** 不新增 library-aware resolver，不把库挂成 AssetSource。
   删除库、断网、卸载绑定之后，已导入资产仍正常加载；`kairos_asset` 里没有资产库代码。
5. **导入/更新/发布都是明确的整体操作。** 先出 pure plan 检查冲突；用户确认后才执行；
   冲突时不动本地文件；失败不留下半个导入。
6. **库写入必须显式。** 绑定本身不自动改变库。Publish 走计划与冲突检查写回；本地目录
   库还可以在 Asset Libraries 的内嵌浏览器里显式创建/删除 `content_root` 里的文件
   （§8.6）。Git 库不 force-push，发布仍只走分支/提交规则。
7. **库身份不等于资产身份。** 两个库可以有同一个 GUID 的条目。它们分别属于各自快照，
   导入时按 GUID 冲突处理（绝不当成同一个资产合并）。
8. **索引不是第二真相。** `.meta` + 文件内容是库的权威；索引是派生，内容取回时按摘要
   验证。索引与内容不一致就拒绝，不默默相信任何一边。

---

## 3. 资产库仓库格式

### 3.1 目录

```
harbor-kit/
  kairos.library.toml                ← 库身份与显示信息
  kairos.library.index               ← 生成的元数据索引（没有文件字节）
  assets/                            ← content_root，可配置
    materials/brick.mat
    materials/brick.mat.meta
    textures/brick.png
    textures/brick.png.meta
    shaders/brick.wgsl
    shaders/brick.wgsl.meta
    models/glb/lantern.glb           ← 源文件，本身不是条目，但在闭包里
    models/glb/lantern.glb.meta
    models/lantern.mesh
    models/lantern.mesh.meta
  README.md
```

```toml
# kairos.library.toml
format_version = 1
id = "7f4e0a4e-0e23-4a8e-9d6d-3a6c1f5b8c21"   # LibraryId，创建后永不变
name = "Harbor Kit"
icon = "icon.png"                                # 可选；相对库根，缺失回退引擎图标
description = "码头与港湾题材的材质、模型和贴图。"
content_root = "assets"                          # 相对库根；可指向现有项目的 res
```

- `kairos.library.toml` 只放**库级身份和显示信息**。资产身份、类型、路径、`EntryDigest`、
  依赖边、源文件产物组、文件 → 摘要表放在 `kairos.library.index`；它**不含文件字节**。
  这份索引由发布者/`Initialize as Library…` 生成，让远端只需要取这份小元数据就能搜索、
  展示和出计划。
- 可选的 `icon` 是库根相对路径（如 `icon.png`），只用于资产管理器列表与详情里的图标；
  本地扫描时由宿主检查规范路径及文件类型。路径缺失、越出库根或字段未写时显示引擎
  图标。刷新时使同名图像缓存失效，列表和详情共用快照中的已解析路径。Git 快照不解析
  机器本地路径。新建本地库会复制引擎图标为库根的
  `icon.png` 并把字段指向它，所以库搬家或复制后图标仍属于库自己。
- **`.meta` + 文件字节才是权威，索引是派生物。** 用完整本地内容重新扫描时，结果必须
  与索引一致；不一致（比如作者改了文件却忘了重新生成索引）报 `IndexStale`，不悄悄相信
  索引，也不拿 stale 快照导入。搜索可以展示索引里有什么，但取内容时还要按摘要验证。
- 内容根的资产规则完全复用项目资产：`<file>.meta` 的 `project.asset`、GUID、
  `AssetTypeId`、loader/processor action、import record、source file 都一样。库没有
  自己的资产 GUID，也没有「库资产类型」。源文件（只有 `import_record` 没有 `asset` 的
  `.glb`）不是条目，但可以是某条目的闭包成员。
- 所有指向别的资产的引用必须落在**同一个库快照的 content_root 内**（库必须自包含）。
  绑定和发布计划都做闭包检查；一个缺依赖的条目可以显示在诊断里，但不能导入/发布。
- 语言、license、作者是可选的展示信息。文件标签沿用侧车记录，支持按标签搜索。
  v1 不做分类树、评分和全文搜索。

生成索引时只保存内容诊断。扫描发现旧索引过期或不可解析时保留提示，
`LibrarySnapshot::to_index` 统一排除这两种旧索引诊断，避免重建后仍被判为过期。

### 3.2 把现有项目「变成库」

新建库时生成清单、索引和一个内容根。把一个**现有项目**当库用，也只是在它根目录加一份
`kairos.library.toml`（`content_root = "res"`）并生成 `kairos.library.index`，不移动
文件、不重写 `.meta`、不复制。编辑器提供一个「Initialize as Library…」动作做这件事。

在管理器的 `+` 菜单选择目录，也可以通过添加无清单且包含 res 的文件夹进入。
名称和内容根可以修改，修改后须重新预览。预览只读，列出拟生成的清单、索引、资产及诊断。
重复 GUID、源组冲突、扫描不完整会阻止确认。未知类型保留为不可导入条目。
确认后重新核对目录，只新建清单和索引，验证通过后建立本机绑定。已有清单或索引不会被覆盖。

**库不能同时是当前项目的一部分。** v1 拒绝 `content_root` 落到当前项目 catalog 扫描范围内
的本地库：本地目录绑定的规范路径必须在项目根之外。否则库的 `.meta` 会被项目 catalog
当成项目资产——`AssetCatalog` 不会因为「它是一个库」而跳过目录。放在顶层 `Library/`
下的 Git 缓存是受控例外（catalog 本来就整体跳过 `Library/`）。要在同一个仓库里共享资产，
做成独立 Git 库再绑定，不要直接指向当前项目内的目录。

### 3.3 索引、快照、校验和诊断

**远端路径（不需要内容）**：

1. 只取清单和 `kairos.library.index`（Git 用 partial clone / sparse 读取，只下载这几个
   blob；服务则可直接给索引）。校验清单 `format_version` / `id` / `content_root`，索引格式
   版本，以及索引声明的文件都在 content_root 内、无路径穿越。
2. 用索引里的依赖声明检查每个条目的闭包是否自包含；产出条目 + 诊断 + 可导入性。没有
   被类型级依赖声明支持的条目记 `not_library_safe`。
3. 不下载任何资产文件。搜索、浏览、出计划只用这个 `LibrarySnapshot`。

**本地路径（内容已经在这儿）**：从 content_root 现场重建同一份索引：解析 `.meta`、
计算 `EntryDigest`、构造依赖边（需要类型级声明，见 §5.2）。如果仓库里已有
`kairos.library.index`，逐项核对；不一致就报 `IndexStale`。本地索引可以直接用于绑定，
不要求先提交索引。

**共享规则**：

- 同一个 GUID 在同一快照内重复 → 相关条目全部无效，不选「第一个」；
- 一个条目的依赖不在本快照 → 该条目不可导入/发布，搜索仍可显示并标明原因；
- 无效条目不能成为 Import 的请求项，也不能被闭包当成满足依赖；
- 条目按路径排序；诊断按文件聚合。**项目 catalog 仍是 fail-fast，库扫描不是它的调用
  别名**：两者共享单条记录的解析和身份校验纯函数，但 `AssetCatalog::load` 对任何问题
  整次失败（现状不变），库快照构建器是新的 tolerant scan，返回「条目 + 诊断 + 可导入性」。
  不要直接拿 `AssetCatalog::load` 当库扫描器。
- 扫描和所有校验都在 host/后台工作；UI 永远只读一个已经发布的快照。

---

## 4. 绑定资产库

### 4.1 来源：只取索引，内容按需

v1 有两个真实来源（两种 adapter，同一个接口：给快照、按需给内容）：

| 来源 | 元数据（绑定/刷新时） | 内容（导入/预览时） |
|---|---|---|
| **本地目录** | 扫描 content_root 生成索引快照；内容没变就不重新取。默认是**本机绑定**。 | 按需读原文件；取回时校验摘要。内容变了 → 摘要不符 → 重新扫描、重新出计划。 |
| **Git 仓库** | 只取清单 + `kairos.library.index`（partial clone / sparse 读取，不要求完整 checkout；需要 Git host 支持部分取回，不支持的不适合做超大远端库源）。`LibraryRevision` 是 commit。只在显式 Refresh 时 fetch。默认是**共享绑定**。 | 按固定 commit 取闭包里需要的文件（blob），校验摘要；不先拉整个仓库。 |

Git 每次抓取快照前，先用 `ls-remote` 确认服务端声明了 `filter` 能力。无法确认时中止抓取，
保留已有快照并显示原因，防止 Git 把 `blob:none` 静默降级为全量下载。

**不需要整库镜像。** 绑定、浏览、搜索、出导入计划都只读 `LibrarySnapshot`（元数据）；
真正导入时才取所选闭包的内容。取回的文件进本机内容缓存
`Library/asset_libraries/blobs/<digest>`（可去重，可淘汰），不是「库的完整副本」；没有
下载过的文件、搜索不依赖它们。一个几 TB 的远端库只要它的索引能取到，仍可以即时搜索、
只导入一个材质和它几 MB 的依赖。索引本身若很大（企业库），可选服务可以分页/服务端筛选；
v1 的 Git 路径先把索引作为文件取全。

**没有「快照拥有全部字节」也能保证一致性**：计划固定 `LibraryRevision` 和摘要；
导入时按固定 revision 取需要的 blob，**逐文件按 `EntryDigest` 的文件摘要校验**，任何
字节与快照不符就中止本次应用并重新规划。这样本地目录在 scan 后被改、或 Git 的引用移动，
都不会 mix 到旧计划里；不需要先把整个库复制到本地来防这件事。取回的 blob 只对应它被
验证的那个摘要；缓存条目和索引缓存分开放。

**远端服务是实现同一接口的 adapter**：给 `LibrarySnapshot`（清单、条目、摘要、依赖）
和按摘要/路径取内容的端点，可做全局发现、托管预览、细粒度权限或大库服务端筛选；写接口
以 `base revision` 做乐观并发控制。服务不定义第二套资产模型或第二真相；客户端仍然先
拿快照、再按需取内容、按摘要验证。v1 不实现服务协议，本地目录 + Git 已够完整的核心
功能。具体候选：

- 静态 HTTP 目录/压缩包：只做 Git 的轻量替代，仍取索引后按需取文件。
- 带搜索索引的 HTTP 服务：大库可在服务端筛选/paginate，只回当前页的条目；客户端落成
  快照片段后 import。**这条是「企业大库」的扩展路径，不是 v1 要求。**
- 托管 publish：immutable revision，非快进拒绝、不 force。

Git 的认证交给 Git（SSH 密钥、credential helper）；凭据绝不写进项目文件。库协议只需要
`kairos.library.toml` + `kairos.library.index` + 普通 Kairos 资产记录；没有 Kairos
自己的服务器也能完整工作（差异是只有整份索引可取，没有服务端筛选）。

### 4.2 绑定存在哪里

- **共享绑定**：项目根 `kairos.libraries.toml`，提交进版本库。内容是团队都应看到的
  声明（Git URL、项目相对路径）。例如：

  ```toml
  version = 1

  [[libraries]]
  id = "7f4e0a4e-0e23-4a8e-9d6d-3a6c1f5b8c21"
  source = { type = "git", url = "https://example.com/art/harbor-kit.git", reference = "main" }
  ```

  `reference` 可以是分支、tag 或 commit；省略时用远端默认分支。

- **本机绑定**：`Library/asset_libraries.toml`，不提交，像 `editor_layout.toml` 一样
  可删。装本机绝对路径、个人库。添加本地目录时默认写这里；只有用户明确「共享」且路径
  能写成项目相对路径时，才写共享文件。
- **缓存**：`Library/asset_libraries/`（加 `.gitignore`）。只放已经取回的索引快照和
  内容 blob；是派生物，可删、可淘汰。绑定声明里不写凭据。

同一个 `LibraryId` 只能有一条有效绑定；共享和本机文件同时声明同一个 ID 是错误，显示
给用户处理，不悄悄按先后覆盖。**不需要 lock 文件**：导入内容是快照，运行时也不读库；
能重现的是项目文件本身。每个导入资产的来源记录（§6.1）记下它导入时的确切条目摘要和
库版本。

### 4.3 生命周期

- **添加**：用户选本地目录或填 Git URL。先取到清单和索引并确认 `id` 存在；`id` 一致后
  建立绑定、取快照。失败不留下半个绑定。**不下载全库内容。**
- **刷新/取回**：重扫本地目录的元数据，或 fetch Git 的索引。生成新快照后整体替换旧快照；
  旧快照的搜索缓存在新快照生效时丢弃。**刷新只改「库现在有什么」，不自动改项目里的
  导入副本**。拉取失败时保留上次成功的索引快照并标记「未更新」；新绑定没有快照就不
  显示结果。
- **每次刷新都重新校验清单的 `LibraryId`**。同一绑定下的清单 ID 变了（本地文件被改，
  或 Git 切到另一个库的提交）就拒绝替换快照，把绑定标成「ID 不一致」；旧的快照不能
  继续冒充当前库。用户可以 Relink 或把新来源添加成另一个库。
- **重新定位（Relink）**：库搬家后，指向同 ID 的新路径。若新目录清单的 ID 不同，拒绝并
  建议「添加为新库」，不能把一个库的来源偷换成另一个。
- **Fork / 复制库**：Git 的标准 fork 会原样保留 `kairos.library.toml` 的 ID，于是 fork
  和原库是同一个 `LibraryId`（同一个更新通道），不能同时作为两个来源绑定。要真的分叉
  更新通道，用显式的「Fork Library…」动作：复制内容并生成新的 `LibraryId`；不自动
  把原库的绑定改指到 fork。
- **移除绑定**：只删声明和缓存。导入资产、它们的 `LibraryOrigin` 都留下；`LibraryOrigin`
  指向的库暂时不可用时，资产照常加载，只是不能检查更新。重新绑定同 `LibraryId` 后更新
  关系恢复。
- Git 的浮分支由 Refresh 决定当前快照。用户也可以在绑定里钉一个 commit/tag。v1 不提供
  自动定时 fetch。

### 4.4 预览与内容取回

- 搜索结果条目的缩略图、源文本预览等需要字节的 UI，也从同一内容接口按需取；先显示占位，
  取回后按摘要验证再显示。用户可以在管理器里「清理未使用的缓存」。
- 没有联网或远端内容未取到时：已绑定库的索引（如果拉过）仍可搜索；没取过的内容显示
  「需要取回」，不能假装文件已经在本地。已导入资产不受影响。
- 绑定/刷新不下载内容；搜索也不下载内容。把「内容按需」做成一个单独接口（按 revision +
  path/digest 取字节），不要让绑定/搜索偷偷退化成全量下载。

---

## 5. 导入：从库快照到普通项目资产

### 5.1 入口和一次导入的输入

用户在库搜索结果（或资产库管理器的浏览列表）里选一个或多个**入口资产**，点
「Import to Project…」。对话框的输入是：

- 选择的库条目（`LibraryId` + 一组 GUID）；
- 一个确定的 `LibrarySnapshot`（只需要元数据）；
- 当前项目的 `AssetCatalog`；
- 项目里的目标目录（点击 Import 后选择；默认匹配库内容根目录或现有目录结构，匹配不到时
  回退到 Project Panel 当前打开的目录）；
- 是否带可选块（默认带有的「源文件产物组」，见 §5.2；见下）。

这些输入先变成一个 pure `ImportPlan`，不直接碰磁盘。

**默认一键导完整，勾选只用于真正的选择，不用于剪掉硬依赖。**（按第一轮反馈调整）

- 硬依赖闭包自动带全，**不提供「取消某个必需依赖」的复选框**——少一个就会得到打不开
  的资产，这不是可配置项，是坏数据。
- 用户选的是**入口资产**和**可选块**：例如「带源文件（可再导入）」可以取消（默认带上
  该组若有）。没有进入闭包、也没有被标 optional 的库内容不会出现。
- 对话框把完整闭包/可选块平铺出来（可展开看每个条目和路径）；资产库质量好时用户只需要
  看一眼摘要、按「Import」。想少导就选更小的入口，或取消 optional 块。
- 如果硬闭包不全，`ImportPlan` 是 blocker，按钮禁用并列出缺什么；不提供「仍然导入
  残缺资产」的开关。
- 库作者可以通过更小的入口条目、清晰的目录、「可选组」来提供 `source`/样例等额外内容；
  不再靠用户逐条点子集。v1 的 optional 块只有源文件产物组（有则默认带上可取消）。

### 5.2 依赖闭包：导入的不是一个文件

从选中的 GUID 出发，对快照里**已经算好的依赖声明**做图遍历，用一个 visited 集处理环。
闭包的边必须可枚举，不能靠试加载去猜：

- **硬依赖——资产引用**：资产定义里明确声明的 `AssetRef`（例如材质 → shader / texture）。
  一种 `AssetTypeId` 要成为「可入的资产类型」，登记时必须同时提供**离线依赖声明**：怎样
  从其规范值读出这些边。没有声明的类型不能只凭后缀导入（快照记 `not_library_safe`）。
  这些边自动带全，不可在对话框里取消。
- **可选块——源文件产物组（source family）**：一个源文件、它的 ImportRecord，以及它产出
  的全部子资产是一个**不可拆的块**。选中其中一个子资产时，如果勾「带源文件」，整组一起
  进（因为 ImportRecord 是整源文件共享的账本，不能只给组内一条写新 base）；如果不勾，
  就一个都不带，只导规范资产。它**不是运行时硬依赖**（`.mesh`/`.png` 等本身就能加载），
  只是以后还能 reimport/编辑的来源。默认带上，可取消。导入预览里列出整组。
- **只以路径保存的必需输入 v1 一律不纳入**：`loader_dependency` / `process_dependency`
  是加载时才产生、按路径而不是 GUID 记的。把来源根换到另一个项目目录后，这些字段
  的相对基准不再成立；v1 不做路径改写、也不猜路径基准。类型若依赖这种输入又没有
  等价的 `AssetRef`/源文件产物组声明，就标 `not_library_safe`，阻塞导入/发布。
  以后要支持，类型级声明必须同时给出「相对 `content_root` 的基准 + 重定基/改写的
  契约」，不能只丢一个路径字符串进闭包。**不通过实际试加载来推导闭包**。

快照生成时把这些声明解析成稳定的边集合（`DependencyGraph`）；`plan_import` 只读它，
不调用 loader。**硬闭包里每个 GUID 和文件都必须在本快照里找到**；缺依赖、跨库引用、
引用项目私有 GUID 都是 `ImportBlocker`，并列出具体项。闭包自动；用户能选的是「哪些
入口、带不带 optional 块」。源文件产物组作为整个原子块进入/退出计划。

**当前项目已有同一 GUID 时的碰撞矩阵**（先查事实，不猜来源）：

| 项目现有资产 | 计划结果 |
|---|---|
| 同类型、同摘要、无 `LibraryOrigin` | 已经满足，不复制、不偷偷写来源。用户可显式「Attach to library」：确认同摘要后写 origin + base；否则它只是普通已有资产。 |
| 同类型、同摘要、来源指向本库 | 已经满足（必要时把 base 推进到现在这个摘要）。 |
| 同类型、同摘要、来源指向另一个库 | 冲突：保留原来源并只用现有 / 改挂到本库（明确后丢掉原库更新关系）/ 取消；不静默改。 |
| 同类型、不同摘要、有本库 origin + base | 结构未变 → §6 的三方 Update；结构变了 → §6.2 的 Re-import。两者都不是普通 Import。 |
| 同类型、不同摘要、无来源或来源别库 | **没有 base，不能称其为 Update**。要「替换现有」必须另行确认（先备份/另存为另一 GUID）；或者取消。 |
| 不同类型 | 身份冲突，阻塞（不能靠 update 猜类型）。 |

**为什么必须把碰撞当正常输入：UUID 只把随机碰撞的概率降得极低，不是保证。** 真正常见
的是**复制** `.meta`（或 fork 一个库）后两个不相关文件共用 GUID；这时不能因为「GUID
一样」就当同一资产。规则：

- 库内条目的完整身份是 `(LibraryId, GUID)`；两个库各有一条同 GUID 不互相合并。
- 项目内一个 GUID 只能有一个资产（catalog 的不变量）。导入前拿 `AssetGuid` 查全项目
  目录并比类型、摘要、来源；命中矩阵就不复制。
- 同 GUID 不同类型始终阻塞。相同类型、摘要不同且无本库基线时默认阻塞。显式替换保留
  项目路径、原 GUID 和项目标签。原文件先另存为无来源的新 GUID 副本，连同其侧车、
  替换内容和来源一起提交。既有 `AssetRef` 继续指向替换后的版本，库内条目不改 GUID。
- 同 GUID 同类型同摘要：按「同一条谱系」的已满足/Attach 分支处理（用户确认后写 editor
  的 `.meta` 来源）。

所选操作通过 `ImportMode::Resolve` 绑定本地资产事实、原来源、目标库和目标摘要。
调整选区或是否带源文件时重置选择，调整目标目录只重新预览。项目变化导致旧选择不再
适用时停止提交。切换或替换时列出原库、目标库以及原更新关系将终止的提示。Attach 和
切换也要取回库条目核对实际内容，只更新项目侧车。保留原来源时不动该资产的文件与基线。

### 5.3 目标目录与目录结构

**目标根目录由用户选。默认路径 = 目标目录 + 该文件在 `content_root` 下的相对路径。**
例如库 content_root 是 `assets`，要导入 `materials/brick.mat` 及其 `textures/brick.png`，
目标目录选 `res/env`，结果是：

```
res/env/materials/brick.mat
res/env/materials/brick.mat.meta
res/env/textures/brick.png
res/env/textures/brick.png.meta
```

这就是「保持库内目录结构兼容」：一份库里相互对应的目录关系原样落进项目；`.meta` 与
文件一起复制，不改名、不拆散、不重算 GUID。闭包里所有文件用同一张映射表，包括源文件
和 `.meta`。v1 不提供「全部平铺」——相对路径可能被 source file / loader 用上，平铺也
更容易撞名。导入后用户可以在项目里任意移动/改名（移动时 `.meta` 跟着走）；引用是
GUID，路径不是身份，日后 Update 也不会因为移动而找不到它。

具体规则：

- 目标路径必须是项目相对路径，拒绝 `..`、绝对路径、symlink 逃出项目根；
- 目标必须在 `AssetCatalog` 真正会扫描的地方：不能是顶层 `Library/`、`target/` 或隐藏
  目录（写进去也不算项目资产），也不能落进某个本地库的内容根。`.kairosignore` 只
  影响 Project Panel 的可见/扫描，不会让资产失效；若目标被它隐藏，计划要明确警告
  「导入后在面板看不到」；
- 写前按目标文件系统的大小写规则检查同名；
- 目标路径已有其他 GUID 的同名文件 → 不覆盖；导入只在本项目内给冲突文件和对应
  `.meta` 依次加 ` 1`、` 2`…（如 `brick 2.mat`），源 Library 保持原名；
- 同路径、同 GUID、同摘要的重复导入是幂等的；
- 第一页面板按 Unity/Tuanjie 的导入窗口交互展示带复选框的资产列表与闭包；点击 Import
  后再打开系统目录选择器。目标目录无冲突时立即开始取回/校验/导入；有路径冲突时回到
  同一面板显示 blocker，并允许再次点击 Import 选择另一个目录。

### 5.4 应用

1. 确认时核对快照 revision 未变；变了就让用户重看新计划。
2. 按计划先把缺少的 content 从来源取回（快照固定 revision；逐文件校验摘要），取不到
   或摘要不符就中止并重算。**计划/确认阶段不需要已下载全部内容。**
3. 按映射把文件、`.meta`、闭包里的源文件落到 staging；把 Library 来源和更新基线写进
   每个导入资产的 `.meta` 项目记录。全部成功后才对项目可见，失败恢复已改写的 `.meta`
   并回滚新增文件，不留半个导入。
4. 刷新项目 catalog / Project Panel（watchers 也可能触发一次，按 generation 合并）。
5. 后续：导入文件就是普通项目资产；它的 `AssetGuid`/`AssetTypeId` 不变，项目里原有
   的 `AssetRef` 不需要任何变化。`.meta` 的 `project.library` 随资产移动/复制，运行时
   加载和 `EntryDigest` 都不读取它。

---

## 6. 来源记录与更新

### 6.1 LibraryProvenance：资产自己的来源与更新基线

导入资产的来源写入其 `<file>.meta` 的 `project.library`（`LibraryProvenance`：LibraryId、
导入时的库名、库内源条目 GUID）。它是项目记录的一部分，随资产移动/复制；项目 `catalog`
读取它，ProjectPanel 用它显示 Library badge/tooltip/状态栏来源，搜索也据此把 Library
源条目与项目文件视为同一个资产。它不参与加载、资产类型或 `EntryDigest`，只在导入
staging 时写入，字段为：

- `library`：LibraryId；`library_name`：导入时的库名；`entry`：库内源条目 GUID。
- `base`：上次成功导入/更新/发布时的带版本 `EntryDigest` 文本。
- `revision`：当时快照的 `LibraryRevision`。
- `source_base`：可选，随包的 `SourceFamilyDigest`。

同一资产以 `.meta` 的 `project.library` 为唯一来源与更新基线：

- 它跟随资产记录和 GUID，改名/移动无需改任何外部文件；catalog 仍是项目资产的唯一身份表。
- Import / Update / 显式 Attach / Keep Local 成功后推进 `.meta` 的基线。Publish 按 §7.2 的逐项预览处理。
  `ProjectRecord` 增加可选字段不改变 `format_version`（缺省即无来源）。
- 复制资产生成新 GUID 不会得到一条新来源；发布进库的资产不应把
  `project.library` 带进库内容（发布计划/执行负责剥除 provenance），把已导入的资产
  发布到另一个库时保留项目原有来源。切换更新来源需要单独确认。
- Inspector 对单个项目选项显示目录中的项目路径、来源库名、库 ID 和条目 GUID。
  有快照时补充库内路径与当前快照版本。它显示最近一次显式检查所得的状态，项目树、
  来源映射或快照实例更换后需要重新检查。刷新失败时标明缓存和错误，解绑后保留
  项目文件携带的来源信息。绘制过程不读盘、不联网。运行时加载始终不读取 provenance。
- 独立账本 `kairos.library-imports.toml` 已删除，没有第二条需要同步的来源记录。

**EntryDigest v1（做快照前先冻结）** 是更新比较用的条目摘要，必须包含「内容 + 定义」，
且算法版本要进类型（不能拿两种算法的 32 字节直接比）：

- 哈希用 BLAKE3，预像以版本串 `kairos.entry-digest.v1` 开头，后面是 `AssetTypeId`、
  **content**、**definition** 三段。
- **content**：资产文件的规范内容摘要。资产类型已经声明稳定语义摘要的（现有的
  `Fingerprint` 属于这一类），用带 `semantic` 标签的它；没声明的类型退化为精确文件
  字节的 BLAKE3（带 `bytes` 标签）。种别不可混用：语义摘要和字节摘要不可互相比较。
- **definition**：`.meta` 的 loader/processor action（名称 + settings）**从解析后的
  类型值**做规范化序列化（不拿原始 RON 文本，注释/空白/字段顺序不影响）。
  **不把 ImportRecord 放进来**：源文件产物组是独立的可选块，下面单独算
  `SourceFamilyDigest`；否则「不带 source 导入」会永远被误报成本地改过。
- **不包含**：`.meta` 的 `project.library` provenance、`processed_info` 这类缓存、路径、mtime、权限位和
  扫描时间。改路径/改名不是内容更新。
- 记录里存的是带版本的摘要（版本 + 字节）。算法升级时，旧版本摘要不与新版本比较：
  显示「需要重新导入」而不是把所有库条目误报成「有更新」，更不得静默当成相同。
- 需要 fixture/golden test，锁住：「只改 `.meta` 的格式空白/字段顺序、只改名」不改变
  摘要；「改内容、改 loader settings」会改变。对走 `bytes` 回退的
  类型**没有**「改内容空白不算」的承诺——它就是精确字节摘要；只有明确声明了语义
  内容的类型才按语义摘要。

**SourceFamilyDigest**（只用于可选的 source family）覆盖源文件字节 + 完整 ImportRecord
（规范化后的 source_fingerprint、entries 的 guid/kind/locator/base/source_lost）。它在
快照里单独给出，可选行；随 source family 一起导入时，资产 `.meta` 的 `source_base`
记录这份摘要。未导入 source family 的项目没有这份记录，也不做 source 更新比较。
同组共享 `source_base`，所以组内任一变化按整组重算/整组应用。

**LibraryRevision** 是快照整体的不透明版本：Git 来源用 commit；本地来源用
`BLAKE3(清单的规范化序列化 + 按路径排序的每个文件路径和字节摘要 + 规范化诊断)`，
**包括无效条目和诊断**，不能只汇总「有效条目的 EntryDigest」——否则只多了一个坏文件时
revision 不变，按 revision 的缓存就漏失效。界面/缓存失效再另有一个每次重建都自增的
内存 generation，不能只依赖跨设备可比的 revision 字符串。

### 6.2 检查更新

更新总是用户发起的（资产库管理器 / 资产的上下文菜单 / "Check for Updates…"）。
当前库快照已经拿到；不自动覆盖。

管理器使用 `UpdateScope::Library`。Project 的单文件菜单和 Inspector 使用
`UpdateScope::Asset(guid)`。按同库的 `source_base` 识别必须一起比较的项目成员，
未带源文件组时只检查选中 GUID。宿主在读取项目资产值和库侧车之前先按范围筛选。
预览、确认、并发变化后的重新计划和重导后刷新均沿用相同范围。选中来源消失时停止，
其他可快进的资产不随本次操作写入。

先看**结构**再看摘要：源文件产物组的成员、依赖边集合、`AssetTypeId`、loader/文件种类
只要变了，就不是「内容更新」。v1 的原地 Update 不接纳结构变化（它不负责给新文件挑
路径）：标成 `Needs re-import`，走进下面的 Re-import 入口（复用 §5 的路径规则）让人
看到完整的新文件与路径表。库内
改名/搬家仍不是结构变化（按 GUID 找，路径不参与）。**更新同一个源文件产物组时整组
一起比较和应用；组里任一条冲突，整组不应用。**

在 `Needs re-import` 行选择 **Review Re-import…** 后，`plan_reimport` 将已确认的
`LibraryOrigin` 传给共用导入计划器。计划器沿用普通导入的闭包和路径规则，允许带有
基线的选中资产及其源文件组在结构变化后重导。

- 现有成员按 GUID 留在当前本地路径（用户移动过也在现处）；不因库的路径变化把本地搬走。
- 新进入闭包的文件要重新选目标根（默认当前主资产所在目录，可改），按 §5.3 的
  content_root 相对路径规则预览落点；与已有文件的碰撞按同一张表处理。
- 源文件产物组整组作为一次原子计划：内容更新 + 新增文件 + 推进 base 一起确认；任何
  项冲突整组不应用。库已删除的旧依赖不自动删除本地文件，只把不再被引用的文件留在
  原处，由用户收拾。
- 没有 `LibraryOrigin`/base 的 GUID 不能走到这里（仍按 §5.2 的碰撞矩阵：显式
  Attach / 确认替换 / 另存 / 取消）。

重导授权只覆盖选中 GUID 及该源文件组。硬依赖继续按 §5.2 检查。
已有成员必须指向本库，类型与 GUID 一致。本地内容与基线和库当前版本都不同时阻塞。
源文件通过项目账本成员及 `source_base` 找回当前路径，来源不明确或本地源文件有改动时停止。
计划中的 `overwrites` 记录每个待替换文件和侧车的完整摘要。下载后重新核对项目与账本，
再通过同一写入事务提交。资产定义采用库版本，保留项目标签和现有 GUID。

对每个带 `LibraryOrigin` 的项目资产，用同一个 GUID 在对应库快照里找条目，比较：

| local vs base | 库当前 vs base | 结论 |
|---|---|---|
| 相同 | 相同 | 已是最新 |
| 相同 | 不同 | **可快进**：安全更新 |
| 不同 | 相同 | 只有本地改了：没有更新；若库可写，可 Publish |
| 不同 | 不同，但 local == 库当前 | 两边改成同一份：视为同步，推进 base |
| 不同 | 不同，且 local != 库当前 | **冲突**，必须选 |
| 库中同一 GUID 对应多个路径 | — | 显示全部冲突路径，修复库后重试，禁止清除来源 |
| 库中 GUID 消失 | — | 「库不再提供此资产」；本地保留，可清除来源 |
| 本地文件缺失 | — | 保留身份明确的侧车时，符合恢复条件可显式选择 Restore from Library |

编辑器通过 `ProjectRecords` 扫描包括缺失值在内的身份记录。孤立的资产侧车仍占用 GUID，
普通 Import 不能借机创建第二个同 GUID 的资产。运行时 `AssetCatalog` 继续拒绝缺失文件。
Check for Updates 默认跳过缺失项。恢复要求库中 GUID 唯一、加载器和类型匹配、源组完整、
库版本的硬依赖已在项目内以预期类型存在。恢复沿用当前侧车对应的位置，保留本地标签。
原文件在下载期间重新出现时停止写入并要求重新检查。文件与侧车一起丢失时，编辑器
没有可靠的原路径和来源信息，须通过 Import 重新选择位置。

能快进的更新只改**内容**和 `.meta` 定义，**不改目标路径**；移动过的导入资产就在它现在
的位置更新。库条目改名或搬家是同一个 GUID，不是更新，不改变项目里的文件名/路径。
首次导入带入库标签。后续更新保留项目侧标签，包括本地已删除的标签。选择使用库版本时
替换内容和加载定义，保留项目身份及源导入记录，并清除与旧内容关联的处理缓存。
重新预览或执行时，如果某行的审阅事实发生变化，该行的旧冲突选择失效。Update 另记
项目资产与侧车的原始字节摘要。整批取回并暂存后，先复核目标及同组成员，再逐项核对
并安装。等待期间发生的本地保存需要重新审阅。
Keep Local 和已收敛的条目也要核对本次推进基线所依据的实际内容和侧车。若索引与
真实 GUID、类型、加载定义、依赖或摘要不符，整批停止，不写入新基线。

### 6.3 冲突怎么办

不自动选边，不自动做字段级/类型级的语义合并。冲突条目保持原样，直到用户选择：

1. **Take Library**：用库版本替换本地版本。可在替换前「保留本地副本」——另存成新
   GUID 的新资产（带上新路径、清来源），再安全取库版本。
2. **Keep Local**：保留本地内容，但记下「已经看过库这一版」：base 推到库当前条目摘要。
   之后该资产是「本地改动」，再次出现库更新时才重新比较/冲突；不会每次检查都弹同一版。
3. **Save Local Copy then Take Library**：本地修改另存为独立新资产（新 GUID），原 GUID 取
   库版本。**这不改指项目里任何已有 `AssetRef`**：原先的引用从此拿库版本；保存的副本
   只是保管/供人工重链用。v1 不做自动批量重链；想继续被原引用使用的本地修改请选 2。

可以只应用无冲突的快进组；冲突组不应用。用户确认后的 Update 也是整体操作：只处理
计划里的 GUID 和闭包，成功才推进 base，失败不留下混合 state。

---

## 7. 发布：把本地资产写回资产库

### 7.1 流程

从 Project Panel 选中一个或多个项目资产（文件夹表示其下所有资产）→「Publish to Asset
Library…」，或在管理器里选一个可写的库并点击「Publish Selection…」。管理器读取
Project 选区，库浏览器的选区与此无关。目标库不可用时不切换到其他库。Git 分支
可写性仍由后台预览和执行时复核，短名称指向 tag 时显示只读原因。发布计划：

- 选目标库、库内目标目录；选择已绑定的可写库，或新建一个本地库（生成清单 + index +
  content_root）；
- 收集与导入同样的依赖声明闭包（源文件产物组整体）；
- 对每个文件生成「项目路径 → 库内路径」映射并预览。**默认保留所收集文件之间的相对层级**
  （源基 = 所选闭包的最小公共祖先或用户选的目录），目标目录由用户选；
- 检查目标库当前快照：同 GUID 已存在、同路径被别的 GUID 占用、闭包缺依赖等都是显式
  的结果，不自动改名或静默覆盖。

### 7.2 写什么、保留什么

- 写资产文件、`.meta`、必要的源文件和闭包成员；**保留 GUID / AssetTypeId / import
  record / loader 设置**，不重发身份，不重写内部 `AssetRef`。
- 导入资产的来源在项目 `.meta` 的 `project.library` 里，不属于库内容；发布必须剥掉
  这个 provenance 字段，不把来源和更新基线带进库。
- 项目侧逐项预览来源变化，所选资产与带入的依赖使用同一规则。未变化的条目不写回项目。
  实际发布的新增或更新项，无来源时建立目标库来源，已有目标库来源时推进基线，来源为
  其他库时保留原来源和基线。预览后的来源变更需要重新审阅。
- **写完内容要重新生成 `kairos.library.index`**，并与内容放进同一次提交/同一个新版本。
  索引必须由实际文件计算出来（§3.3），不能手改；它只是派生元数据，`.meta` 仍是权威。
- **先组成候选包，再检查目标库**：所选 + 依赖声明闭包里尚未在库里的成员默认一起进包，
  且按路径表逐项列出（不能把私有资产悄悄发布；用户不愿发布某个依赖，整个计划阻塞）。
  把新增成员也算进去之后，最终闭包必须自包含——不是「发布前目标库就已有整张图」。
- 对目标库的检查如下（按 GUID 查，不按路径猜身份）：

  | 目标库现状 | 发布计划 |
  |---|---|
  | 无此 GUID，目标路径空闲 | 新增 |
  | 无此 GUID，目标路径被别的 GUID 占 | 阻塞；改目标目录或明确改名，不覆盖 |
  | 同 GUID、同类型、同摘要 | no-op；保留库里已有的路径，不在新路径再造一份 |
  | 同 GUID、同类型、不同摘要 | 更新该条目在**库里已有**的路径（不是本地现在的新名字），产生新版本 |
  | 同 GUID、不同 `AssetTypeId` | 阻塞（不能拿发布来改身份/类型） |
  | 本次闭包新增的依赖在库里已有、但摘要不同 | 该依赖作为更新项显示并需确认；不静默覆盖 |

- 发布不会删除库里的条目。本地目录库的下架由内嵌浏览器显式删除（走系统回收站并重建
  索引）；Git 库的下架仍是在库仓库里删除文件，走正常 Git 审阅。

### 7.3 Git 库怎么写

**「可写」需要单独判定**：本地目录绑定按文件系统权限实际可写；Git 绑定只有声明的是
**分支**（`reference` 是 branch，不是 tag/commit）且凭证允许 push 才算可写。钉在 tag 或
commit 上的绑定只读——要发布就改绑定的分支，或先 Fork Library。发布时用的 push 目标
就是绑定里声明的那个分支，不能由发布计划偷偷换别的 ref。

Git 库的写流程以它的本地快照为起点，fetch 最新后在当前工作里生成一次提交：

1. 以发布计划对应的快照为 base，再 fetch 一次确认远端没动；动了就重算计划。
2. 按映射写文件、重新生成 `kairos.library.index`、做 commit（提交信息自动生成，可改）。
3. 用户确认后 push 到声明的分支。**只接受 fast-forward，不 force push**。被拒时：当前
   快照不变，失败的 commit 只能留在明确的临时/pending 标记下（永远不进快照、不进搜索），
   本次发布结束；重试就是重新 fetch、按最新 base 重新出计划，不自动复用旧提交或旧计划。
4. 成功后 fetch/scan 新快照；`LibraryRevision` 是新 commit。

受保护分支、没有写权限、凭证不可用都在执行前/执行后作为可见错误。v1 不做自动创建 PR。
本地目录库发布也走同一计划，但写入前要重新扫描来源并比对摘要：来源在计划之后变了就
重算，不能覆盖别人刚写的内容。它若自身是个 Git worktree，提交由用户自己的 Git 流程
负责；编辑器不擅自 commit。

2026-12-28 落地：Git 绑定的分支可写性由 `git ls-remote --symref` 解析（省略
`reference` 时用远端默认分支）；发布在裸缓存仓库里用临时 index + `commit-tree` 生成
一个正常提交，只替换发布的文件与 `kairos.library.index`，其他 tree 条目保持不动。
提交信息由发布计划自动生成并在对话框里可编辑。push 关闭 `push.force`，被拒时远端不
变，快照和项目 `.meta` 也不前进；成功后才以新索引生成并缓存新快照、推进项目 `.meta`。

Git 提交推送前，宿主在项目 `Library/asset_libraries/publish/` 中按库保存本次提交、
父版本、涉及的 GUID、类型以及原来源和新基线。这个临时记录与 Git 缓存分开。推送成功
但项目记录未写完时，关闭原发布对话框，管理器显示提交版本和 **Recover Origins**。
该操作只补写项目来源，按 GUID 找到当前路径，保留本地编辑，并跳过已经同步的记录。
原来源已改变时停止，避免重挂其他库。完成后清理临时记录，再次发布前必须先完成恢复。

如果推送回执丢失，先用 `ls-remote` 核对目标分支。仍不能确定时保留待确认记录和旧快照。
恢复时重新获取绑定版本，核对提交和索引中的资产基线。分支仍在原父版本时清理未生效的
操作，不推进项目基线。若版本既非预期提交也不是原父版本，保留记录并报告分歧。

### 7.4 发布后的同步

发布成功后，如果本地资产在发布期间没有再次修改，把它 `.meta` 里的 base 推进到这次
新快照对应的摘要（相当于「它刚和库同步过」）。别的项目 Refresh 后才会看到
新版本，而且仍然要在 Check for Updates 里显式更新——没有人会被自动覆盖。

---

## 8. 搜索与界面

### 8.1 开关与语义

- 搜索框仍是原入口，原四个项目 **SearchScope 完全不变**：`All / In Assets / In Library /
  Selected folder` 只筛项目内结果。
- 在 ProjectPanel 工具栏加一个常驻的 **`Asset Libraries`** 单图标切换按钮（与
  hidden-files eye 同一类方形工具栏 toggle，位于搜索栏与 hidden eye 之间，搜索栏/按钮
  与按钮/hidden 之间各有一条紧贴按钮背景的 1 px 工具栏分割线），不随搜索激活/结束显示
  或隐藏，也不进入 scope 分段。按钮有开/关两枚图标（三本书+书架 / 同图标加斜杠，对齐
  hidden eye 的 on/off 画法）。默认**开**。开 = 在当前搜索词的项目结果之外，**追加所有已绑定库的
  匹配条目**，不改变四个 scope 对项目的含义。没有绑定库时不进入跨库模式、不改变普通
  搜索的计数和状态提示；之后绑定库即可生效。范围窄到放不下时 toolbar 只收起搜索框，
  该按钮与 hidden eye 仍常驻。
- 开关状态与 `ProjectView::show_hidden` 同一归属：存在
  `ProjectView::include_libraries`（运行时 view intent），清空搜索、关闭再打开面板都
  不重置；和 hidden 一样不写项目配置、不落盘（D13）。它只在**有搜索词**时影响结果：
  空搜索不把库的几千个条目倒进 Content。
- 库条目是资产，不是目录，所以库搜索不返回「库内文件夹命中」；`t:folder` 只命中项目
  文件夹。v1 不加 `lib:` 语法；将来要按库筛选再加。

### 8.2 匹配什么、结果怎么排

- **同一份查询语法和匹配规则**：空白分词 AND、`-` 排除、裸词匹配名字（含 `/` 时匹配
  相对路径）、`t:` 类型、`p:` 目录路径。库条目的路径是 content_root 下的相对路径。
  两边都把输入投影成同一个 `SearchCandidate { name, path, file_type family,
  asset_type: Option<AssetTypeId> }`；`t:` 两边走同一条规则：FileType 的
  id/label/extension/alias，**或者**稳定 `AssetTypeId`。能拿到项目记录的项目文件和库
  条目都填 `asset_type`，普通文件只有 file_type；不能让 `t:` 在库那边是另一种语义。
  所以 `t:material` 与 `t:mat` 在两段结果里问的是同一个问题。
- 库快照里的可见性/排除/隐藏规则在扫描阶段已经解决；搜索不再读磁盘。
- **结果分两段**（`SearchResults { project: Vec<NodeId>, libraries: Vec<LibraryHit> }`）：
  先项目结果（原顺序原样），再按绑定顺序的库结果；每个库条目带一个小
  的库名 badge 和文件类型图标。状态栏计数写成 `N results · M in libraries`。
- 库没有取到/索引还没建完时，在结果区显示一行可见状态（管理器里是详细错误），不能
  假装「没有命中」。刷新快照后旧结果和旧缓存按 snapshot generation 立即丢弃。

### 8.3 结果能做什么

| 动作 | 行为 |
|---|---|
| 单击 | 选中该结果（沿用 Content 的选择规则） |
| 双击 / 右键「Import to Project…」 | 打开导入对话框；默认目标目录优先匹配库内容根/现有目录结构，否则回退当前 Content 的目录；不开库文件本体 |
| 右键「Reveal in Library」 | 只在内容已取回时可用：本地目录里定位库源文件，或定位本机缓存 blob；未取回的远端内容不假装有路径 |
| 右键「Copy Path」 | 复制库内相对路径 + 库名（不是本机绝对路径） |

2026-12-27：M2 先落地搜索展示与单击选中；2026-12-28 M3 已接入双击 Import 对话框、
右键 Import / Reveal（仅本地库）/ Copy Path，库条目始终不加入项目树。导入成功后不再
保留两条资产：项目文件自身在 `.meta` 里记下来源，跨库搜索移除对应的 Library 命中，
只显示带 Library badge/tooltip 的项目条目，双击打开项目文件；导入完成后的重扫以首个
导入路径为 focus 选中并定位它。

不把库条目加到左树，不动项目树的选择/展开/`ProjectView`。项目里导入后的文件照常显示为
普通项目资产（也有项目搜索结果）；它从自身 `.meta` 的 `project.library` 显示库名
badge、tooltip 与状态栏来源。跨库搜索里同一 GUID 的 Library 命中被项目条目取代，
两个结果不再同时出现；导入完成后的项目重扫会选中并定位到该项目文件。

### 8.4 资产库管理器

从现有 `Assets` 主菜单进 **`Assets ▸ Asset Libraries…`**。外层仍是库列表 + 选中库
详情（不是项目树根）；详情底部自 2026-12-25 起是内嵌的 Library Browser（§8.6）：

- 每个库：名字、LibraryId/来源、快照 revision、资产数、状态（可用 / 取回中 / 有错 /
  未找到）、最近一次扫描/取回时间；
- 操作：**Add Local Folder… / Add Git Repository… / New Library… / Initialize as Library…**、Refresh、Relink、
  Remove binding、Publish to…、Check for Updates…；
- 添加时显示清单 ID 是否一致；现有项目没有清单时提供 Initialize as Library…；没有网络
  或 Git 失败时显示原因；
- 选中库的 `content_root` 直接在详情底部的浏览器里按文件夹树 + Content 网格浏览，无需
  先搜索；旧的逐行 `Entries (N)` 文本列表不再绘制。浏览器是那个面板的一部分，不是
  新 Panel。导入仍走同一个计划对话框。

导入对话框必须显示：所选 + 自动依赖闭包的带复选框文件夹树（按库内相对路径保留层级，
文件夹可展开/折叠，硬依赖锁定）；点击 Import 后再选择目标目录（默认匹配目录）。
更新对话框必须显示三方摘要与不可自动决定的冲突选项。发布对话框要显示闭包、
库内路径映射、将新增/更新的条目及是否要推送。

### 8.5 例子（贯穿一遍）

1. 绑定本地 `harbor-kit/` → 得到 snapshot（52 条，其中 1 条缺 texture，不可导入）。
2. 打开 `Asset Libraries` 开关，搜 `brick` → 项目命中 0，库命中 `materials/brick.mat`（另有
   `…/brick.png`），badge 写 Harbor Kit。
3. 双击 brick → Import 预览从索引里出：brick.mat + textures/brick.png + shaders/brick.wgsl，
   目标 `res/env`，路径表保留 `materials/`、`textures/`、`shaders/` 三级。确认后才去取
   这 3 个依赖的内容；覆盖的都是小文件，几 TB 的库其余部分不动。三个资产以原 GUID
   进入项目，来源和更新基线写进各自 `.meta`。
4. 库更新了 brick.png → 下次 Check for Updates 只把 png 列为可快进（材质没改）；应用后
   材质对它的 AssetRef 仍是同一个 GUID，加载路径随 catalog 当前地址更新。
5. 本地改了 brick.mat → Publish to Library：同 GUID 写成新 commit；别的项目 Refresh 后
   看到「brick.mat 有更新」，由它们自己决定是否 Update。删除库目录后，本地材质仍然加载。

### 8.6 本地库内嵌浏览器（2026-12-25 已落地）

**布局**：不新增独立 Panel，入口仍是 `Assets ▸ Asset Libraries…`。库列表和选中库标题
留在上方；选中库的 `Entries (N)` 文本折叠区已删除，旧详情行收到 `Library details`
折叠块里，剩余高度全部给内嵌的 Library Browser。浏览器复用 ProjectPanel 的
`ProjectStyle`、`TreeView`、`ContentGrid`、搜索框和搜索语法：

- 工具栏：`+ ▾` Create 菜单、Search 框、隐藏文件眼睛；
- 左：文件夹树；右：面包屑（搜索时替换为搜索范围）与 Content 网格/列表；
- 底：`N items` / `N results` 状态栏；两栏之间是共享的 Splitter。
- 浏览根是 `manifest.content_root`（Harbor Kit 是 `res/`），所以
  `kairos.library.toml` / `kairos.library.index` / 库图标等簿记文件不出现在浏览器里。
- 浏览器只读 `LibrarySnapshot`：`files`（全部实际文件，含 `.meta`、源文件、shader 等，
  不是只列可导入的 entries）加上了 `directories`（含空目录的目录表，只供浏览，不进
  `LibraryIndex`）。行图标、名称/后缀、隐藏规则仍走 `FileTypeRegistry`：点和 `.meta`
  默认隐藏，眼睛可显示。浏览器的树/视图状态是面板本地的一个合成 `ProjectState`，
  不写 `EditorState::project`、不进项目树也不进资产 catalog。
- 搜索使用 `SearchQuery` 的同一套语法（裸词、`-`、`t:`、`p:`）与相同的隐藏项规则；
  默认 **Whole library**，可切到 **Selected folder**。库树没有项目的系统目录，所以不
  画 `All / In Assets / In Library` 这些项目专属 scope。结果平铺在 Content；左树
  仍保持完整；双击文件夹结果导航并清空搜索。
  这是选中库内的浏览搜索，不是 §8.2 的 ProjectPanel「带库搜索」开关（M2 已于
  2026-12-27 落地）。
- 单击树行选中并更新当前目录（文件 → 父目录），双击文件夹导航/清空搜索；
  Content 中单击只改选择。Ctrl/Cmd-click 与 Shift-click 走和 ProjectPanel 相同的
  选择手势（树行用可见行范围，Content 按自己的可见顺序）。文件双击打开、任意重命名、
  拖拽移动与文件外部打开在后续轮次落地（见下）；Git 只读模式不提供这些命令。键盘
  导航、缩放和双栏 reveal 已在 2026-12-27 Round 2 与 ProjectPanel 共享（见下）。

2026-12-27 搜索定位与交互共享修订：ProjectPanel 与 Library Browser 的搜索生命周期
统一由 `project::SearchSession` 持有，查询文本/范围/解析缓存和 pending reveal 不再
各自复制一份可变状态。搜索框聚焦时 `Esc` 按 Unity 语义一次清空并结束编辑；搜索中
选中结果后退出搜索（Esc / × / 删空查询）会按 anchor 优先规则定位选中项——展开祖先、
把 active 切到其父目录（文件夹结果也是父目录）、保留整组选择，并在下一帧同时滚动
Tree 和 Content。`F = Frame selected` 也走同一条路径；`Selected folder` 范围在树行
点击时保持搜索，其他范围清搜索并导航。`LocateSink` 区分“用户退出搜索必须定位”与
“显式导航直接清搜索”，防止 Browser 再次漏掉定位。完整交互矩阵与分轮计划见
[browser-parity.md](../project-panel/browser-parity.md)。

2026-12-27 Round 2：Library Browser 接入共享的键盘、reveal 与缩放类型。
`project::browser_keyboard` 为树和内容网格提供同一套方向键/Home/End/Shift 扩展/Ctrl+A/
Enter/F2/Delete/Esc 语义，两个 Panel 只负责把 `BrowserKeyOutcome` 适配到各自的
action/local state；`project::browser_reveal` 把选择/搜索/键盘/重命名后的滚动定位统一为
“一条路径 → Tree + Content 两个滚动目标”，并按“当前状态立即 reveal / 等 action 落地
下一帧 reveal”区分；`project::browser_zoom` 统一状态栏缩放条几何、拖动本地预览、单击/
拖拽提交一次和双击复位，ProjectPanel 写回 core action，Browser 直接写本地 synthetic view。
键盘 F2 现在也支持树行的行内重命名取消/提交；文件 Enter/双击外部打开与右键菜单仍待
Round 3。

2026-12-27 Round 3：右键菜单与外部打开收口。`project::browser_menu` 定义共享的
`BrowserMenuCommand` / `BrowserMenuTargets`，Open、Open With（含 Choose program…）、
Create、Tag、Rename、Copy Path、Reveal、Delete 的顺序、可用性和选择范围只在共享模块
计算一次，ProjectPanel 与 Library Browser 各自只写命令适配；Browser 现已补齐文件
Open / Open With / Reveal / Copy Path、任意非根行 Rename（树与内容网格）、文件双击与
Enter 打开。core 用 `OpenFileRef::{Project, Library{library, path}}` 统一启动器解析：
Project 与 Library 文件走同一个 `effective_launcher`、Ask 队列和 `Open With` picker，
库文件按绑定的 library root + snapshot `content_root` 解析真实绝对路径，由
`AssetLibrariesEffect::{Open, Reveal}` 交给宿主；打开失败进入 Asset Libraries notice
而非 Project 状态栏。已覆盖 core 路由测试、Browser 菜单/双击/Enter/Rename/Copy Path
测试和宿主失败归类测试。

2026-12-27 Round 4：拖拽移动与 OS 拖出收口。`project::browser_drag` 统一两栏的
拖拽负载（选中项顶层路径）、最近文件夹 drop、内容网格只接受文件夹、跨栏
target 解析、ghost 内容、`DragAdvance` 输出、Cannot Move 冲突弹窗和 OS 拖出预览
图标；ProjectPanel 与 Library Browser 只把同一个 `DragAdvance` 映射到
`ProjectAction` / `AssetLibrariesAction`。Library 新增
`LibraryFileOperation::Move(Move)`：reducer 用当前 snapshot 建树后调用共享
`plan_move`，把类型保证的 `Move` 交给宿主现有的 `FsOpKind::Move`（`.meta` 随行、
索引重写、完成后 fresh scan），名字冲突/自嵌套在请求前按与 ProjectPanel 相同的
文案拒绝。Browser 现可从树或内容网格拖拽移动、跨栏投放、Escape 取消、冲突弹窗，
移动完成后像 ProjectPanel 一样保留整组移动项的选择并 reveal 目标目录。拖出窗口时
发出带真实 content-root 路径与预览图标的 `DragOutRequested`；宿主
`AssetLibrariesEffect::DragOut` 由拥有窗口的 `EffectExecutor` 走与 ProjectPanel
相同的原生拖放会话，失败进入 Asset Libraries notice。

2026-12-28 远程只读 Browser：Git 绑定的快照同样投影到内嵌 Library Browser，但使用空
的合成根，永远不读取本地 `content_root`，也不请求本地缩略图。工具栏在本地库的 Create
位置显示 `Read-only`，状态栏计数后缀为 `read-only`；Create 菜单不绘制，右键菜单经
共享 `BrowserMenuCapabilities` 保留文件夹 Open、Copy Path 与 M3 的 Import to
Project…，ProjectPanel 与本地库继续使用完整命令集。Create/Rename/Delete/Tag/Reveal/
Open With 与文件 Open 在远程库不提供；F2、Delete、Enter 打开、双击文件、拖拽移动/
拖出在只读模式下不发出任何写或打开动作，仅用状态栏提示只读或内容未缓存。M3 已让远端
导入按需取回闭包 blob 并校验；仍未接的是把远端字节当作本地缓存后的预览与直接打开。

2026-12-28 刷新与悬停反馈：`row.scanning` 为真时，库列表行与选中库详情中的扫描状态
都会绘制同一条 `paint_indeterminate_progress` 不定进度条（列表行沿用 24 px 行底部
进度条，内容整体上移 1 px，与 pending Git add 占位行一致）。`rows` 的文件行与内容单元
新增 owning Library 参数，Browser 从所选快照的 manifest 名称传入，tooltip 顺序为
文件名（网格模式）→ `Library: <名称>` → 原有 `Tags` 小节；ProjectPanel 跨库搜索命中
`library_content_item` 同样把库名放进 tooltip，badge 不变。项目自身文件与文件夹不
增加 Library 行。

2026-12-28 M3 Import：域层新增 `import.rs`，冻结目标目录规则、`ImportPlan`、
`ImportDisposition`、`ImportBlocker` 与 `LibraryOrigin`。规划器
从选中 GUID 出发带全 `DependencySpec::Asset` 硬闭包（visited 集处理环），按条目
`source_family` 原子加入源文件与整组产物（可取消），为每个资产生成 asset + `.meta`
映射（source family 另带 source + `.meta`），检查 `AssetCatalog` 现有 GUID 的
类型/摘要/来源矩阵、目标路径已有项（含 Windows/macOS 大小写规则）、目录/隐藏/保护
路径与预定的重复目标；缺失依赖、错类型、未知依赖、非 `library_safe`、快照 stale、
缺文件、更新/替换/别库/类型碰撞都变成 blocker，不修改任何文件。`AlreadySatisfied`
不复制也不偷偷写来源；本库同摘要只刷新 `.meta` 的 revision/base；真正复制或本库已存在才写
`.meta` 来源。宿主 `asset_library/imports.rs` 在执行前重算计划并要求
与确认的计划逐字段相等；随后生成 staging，按绑定来源本地读取或 `git::fetch_file` 取
固定 revision 的 blob，逐文件核对 `FileDigest`，并为导入资产的 `.meta` 写入
`ProjectRecord.library` 来源；再用 create-new 安装文件（拒绝覆盖和
symlink 父目录），失败回滚本次创建的文件/目录并恢复已改写的 `.meta`；staging
清理不影响结果。成功返回 `ImportOutcome`，app 将项目 catalog 标脏并显式请求一次项目
重扫。core 的 `AssetLibrariesAction`/`AssetLibrariesEffect` 加入计划、资产选择、
目录选择、确认、完成协议与 token 去重；app 级 `import_dialog` 按 Unity/Tuanjie 的
`Import Unity Package` 式流程展示库名、按库内相对路径分层的带复选框文件夹树、source family 开关与
blocker。Library Browser 文件右键与
ProjectPanel 跨库搜索命中的双击/右键都发同一个导入请求，后者 Reveal 仅本地库提供。
导入预览按 §5.2 处理显式 Attach、来源切换与替换。已有本库基线且内容不同时，
从 Check for Updates 进入更新列表，结构变化由该列表打开 Re-import 预览。

2026-12-28 反馈修订：导入窗口第一页不再编辑目标目录，也不再提供 Update Preview；
折叠的文件夹保留在树中，点击文件夹复选框只取消该文件夹下的入口资产；硬依赖与
source family 以锁定勾选保留完整闭包；`Import` 按钮在闭包有 blocker 或无事可做时
禁用，点击后进入 native 目录选择器。
默认目录匹配规则由 core 的 `default_import_destination` 计算：优先项目里与
`manifest.content_root` 同名的目录，否则按闭包父目录在项目中的存在数量评分选择匹配
目录，再回退当前 Content 目录；目录选定后重算计划，无 blocker 立即执行，否则保留
blocker 预览并允许再选目录。`ImportDialogRequested` 的 destination 现在只是匹配失败
的回退值。ProjectPanel 跨库搜索结果按 `imported_assets`（boot 从项目 `.meta` 的
provenance + catalog 读取）合并：同 GUID 的 Library 命中不再出现，
保留项目文件自身，并显示其 `.meta` 来源的 Library badge/tooltip/状态栏；双击打开项目
文件，不保留单独的 Library 隐藏/定位分支。导入完成请求重扫时以首个导入路径为 focus，
重扫落地后选中并定位到项目文件。Windows `Reveal` 使用 `raw_arg` 发送
`/select,"<path>"`，不再让标准参数转义破坏 Explorer 的开关。

2026-12-28 来源与改名修订：删除 `kairos.library-imports.toml`，把 base/revision/
source_base 并入 `.meta` 的 `project.library`，规划器从 `.meta` 读取 origin。导入
目标路径冲突（不同 GUID 的同名文件）由导入计划自动处理：在同一目标目录内给冲突的
导入资产文件及 `.meta` 依次加 ` 1`、` 2`…（`name 1.ext`、`name 2.ext`），源 Library、
远程库和 GUID 都不改，按钮保持普通 **Import**。同 GUID / 来源库冲突仍阻塞，不能用
改名绕过。导入执行期间弹窗显示进度条和 `已完成 / 总文件数`，本地与 Git 来源共用；
宿主每暂存一个文件回报一次进度，staging 装完后再更新已存在同库资产的 `.meta` 基线，
任何失败都恢复已修改的 `.meta`。

2026-12-25 反馈修订：浏览器外面套一层 `browser_group_*` 的深色圆角 frame（1 px
outline + 3 px inset），把 toolbar、header、两栏和 status bar 收成一个视觉 group；
当时空的 Content body 也先铺 `ProjectStyle.background`，不再透出页面底色（这一层在
第三轮里撤掉，改由浏览器 group 统一承托）。工具栏不再手抄
ProjectPanel：`project::toolbar` 共用 Create 触发器的两个测量 bar 和 9×6 caret、Create
菜单、搜索场几何、眼睛按钮与两侧 1 px 分割线。行内编辑相关且两边真的共用的 `Pane`、
`RenameEdit`、`PendingCreate`、`DeleteDialog` 抽到 `project::row_edit`；`PendingReveal`
仍只在嵌入浏览器里（ProjectPanel 的等价值由 core 的 `ScanState::focus_after_scan` 承担），
没有硬搬进共用模块。
隐藏文件眼睛的开态除了换 eye_open 图标，还会用 `toolbar_icon_active` 的专用高对比 tint
（dark 白 / light 墨）；两张 `eye_open.png` 的 alpha 也提到叉眼同量级（提取脚本会重现
这个对比度），让开态在更亮的激活底色上仍然比背景亮。空闲态仍用原来的白色 tint，不改
图标平时的观感。

2026-12-25 第二轮反馈修订（结构共享）：浏览器不再维护一套平行 chrome。
`project::browser_shell` 统一两栏几何、Splitter、状态栏底/顶线与文字（`BrowserLayout`、
`status_chrome`、`status_text`、`count_label`、`selection_label`）；`project::content`
现在接收 `ProjectState`、搜索 scope 表与 id salt，内嵌浏览器直接调用同一套 header
（breadcrumb / scope tabs 及其窄栏折叠）、body、empty state 与 ContentGrid；
`project::selection` 的 `SelectGesture` 把单击、Shift/Ctrl-click、右键先选与空白清选
统一成同一种意图，ProjectPanel 把它变成 `ProjectAction`，浏览器把它应用到自己的本地
合成 `ProjectState`。core 的 `ProjectState::select` / `select_content` /
`toggle_folder` / `navigate` 是这两种出口共用的语义；因此浏览器现在也有 Ctrl/Cmd 与
Shift 多选，但不含键盘导航。右键 Delete 与 ProjectPanel 一样作用在整组已选条目上。

2026-12-25 第三轮反馈修订（小尺寸、缩放与索引修复）：内嵌浏览器的树、ContentGrid 和
content header 不再铺 `ProjectStyle.background` / `header_bg`，统一让
`browser_group_background` 这层外表面透上来；只保留 toolbar / status 自己的 chrome
色。browser group、树与 content 的 `Ui` clip 收紧到各自 rect，header 里原本覆盖它的
`set_clip_rect` 也改成只收缩；短面板里 `ScrollArea` 的 64px 最小视口不会再把行名或
面包屑画到 group / status bar 外（ProjectPanel 的树也收紧）。
`BrowserLayout` 在宽度小于两条最小宽度之和时按比例缩放两条下限，不再在阈值处跳回
最小树宽；`SplitterOutcome::changed` 只认 pointer drag，不把 `Response::changed()` 的
几何 clamp 当用户手势，而且只有真的改变过边界的拖动才在 release 时提交比例：窄到
不能移动分栏时拖它、或拖 Panel 右下角改宽，都不会把 clamp 值存成用户选择的分栏。

**索引修复**：错误弹窗遇到 `IndexStale` 时提供 `Repair Index` 按钮，并说明它从当前
`.meta` 与文件重建 `kairos.library.index`、随后重扫，且会改动所有绑定该库的项目看到的
库源文件；弹窗关闭后详情标题行仍有同名的持久入口。新的
`RepairIndexRequested` action / `AssetLibrariesEffect::RepairIndex` 与 Refresh 共用
每库 `scanning` gate 和 generation：host 先按当前内容扫描，去掉旧的 `IndexStale` /
`InvalidIndex` 诊断，写回索引再扫描，成功才返回 `Fresh` 快照。它只写索引、不改内容；
普通 Refresh 仍只核对而不擅自覆盖库里的 checked-in 索引。

**创建**：工具栏或行/空白处右键的 `Create` 来自
`FileTypeRegistry::create_entries()`（与 ProjectPanel 同一张表、模板、默认名和
文件名规则）；创建到当前目录（右键文件时是它所在目录，右键文件夹时是该文件夹）。
成功扫描把新行放进树后自动进入行内命名：Enter/失焦提交，Escape 取消；提交走专用的
`RenameEntryRequested`（只服务创建后的命名，本轮不暴露任意 Rename 菜单）。

**删除**：行/Content 右键 `Delete` 先弹确认框，删除按钮是 Danger；确认后交给宿主，
沿 `project::fs::execute` 的同一实现把主文件与 `FileTypeRegistry` 声明的伴生
`.meta` 一起移入系统回收站（失败就报错，绝不降级成永久删除）。弹窗明确提示这会修改库
源文件、影响所有绑定该库的项目。根不能删。

**写入边界与一致性**：只有 `LibrarySource::Local` 的 `content_root` 可写；Git 库
仍只读，等到 M5 的分支/提交规则。创建/重命名/删除都由 core 的
`LibraryFileOperation` 校验（路径必须属于当前 snapshot，名字必须通过 `FileName`），
分配新的 generation 并让宿主执行；宿主改完文件后**重扫并写回
`kairos.library.index`**，再以一个新 `LibrarySnapshot` 返回。旧 `IndexStale` 诊断不
写回新索引；成功后是 `IndexState::Fresh`。扫描失败保留旧快照并显示错误；乱序的旧
generation 不覆盖当前结果。每个库同时只允许一个 in-flight 请求：`scanning` 时新的
`RefreshRequested`、Create/Rename/Delete 与 `RemoveRequested` 被 core 拒绝（不分配
generation、不产生 host effect，并留下可见 notice）；管理器的 Refresh / `−` 同时禁用，
浏览器侧也不先改 pending/rename 状态。这样两次文件操作、「操作 + Refresh」或
remove/re-add 不会各 spawn 一个 worker 同时改同一个内容目录与同一份
`kairos.library.index`；当前扫描的结果落地后才接受下一个。新绑定的安装总是消耗新的
generation，旧绑定迟到的 completion 不能命中它。host worker 若没有结果就断开，服务
按 job 的种类回 `Scanned(Unavailable)` 或 `FileOperationFailed`，从而释放 `scanning`，
不会让库永远锁住。其他绑定同一库的项目要 Refresh 才看到变化。

Import、Update、Publish 和推送后的来源恢复都会改项目文件或来源记录，项目内一次只执行其中一个。
同一库在执行期间不能刷新、编辑、修复或移除，其他库可独立扫描。三个对话框的
`DialogPhase` 携带请求号，只有当前阶段能消费相应回执。选择目录后会重新预览，
期间库 revision 变化时必须再次确认。写入前的文件校验和事务保护继续生效。
移除绑定通过 `RemovalCompleted` 匹配请求代次，失败后保留原绑定并允许重试。

这有意修订了此前「绑定只读、库写入只经 Publish」的限制：本地目录库的浏览器是另一个
显式写入入口；Publish、Import、Update 的计划与冲突规则不变。

---

## 9. 代码落点与最小接口

**Asset Library 的发现/绑定/计划全部是 editor 侧的东西。** `kairos_asset` 是游戏运行时
加载模块，不为 Asset Library 增加模块、注册项或运行时依赖；`AssetRef` / `AssetServer` /
`ProjectAssetResolver` 不动。`ProjectRecord` 只增加不影响加载、身份或 `EntryDigest` 的
可选 `library` provenance 字段，使导入资产的来源随资产 `.meta` 一起移动/复制。一个新的
editor-only crate 读取 `kairos_asset` 已有的 `AssetGuid`、`AssetTypeId` 和项目记录；
依赖方向是 editor → asset，不会反过来。

| 层 | 放什么 |
|---|---|
| 新 crate **`kairos_editor_asset_library`**（纯 domain，无 IO、无 egui） | `LibraryId`、`LibraryManifest`、`LibraryRevision`、`LibraryEntry`、`LibrarySnapshot`、`EntryDigest`、`LibraryOrigin`、索引/依赖/计划类型；`plan_import / plan_update / plan_publish` 与 Re-import 模式；依赖声明契约。只依赖 `kairos_asset` 的公开只读类型。 |
| `kairos_editor_app::asset_library` | 两个 `LibrarySource` 适配器（local folder / git）、只取索引/按需取内容的 provider、内容摘要缓存、容错扫描的 IO 壳、watcher、绑定文件读写、执行 Import/Update/Publish 的 host job（含 `.meta` provenance 写入）；以及本地库 `content_root` 的创建/重命名/删除、重扫和索引写回。 |
| `kairos_editor_core::project` | 搜索候选字段的抽象和库结果类型；`include_libraries` 存在 `ProjectView`（和 `show_hidden` 一样的运行时 view intent，不落盘）。不依赖 provider/网络/IO。 |
| `kairos_editor_component` | 管理器、内嵌 Library Browser、搜索开关、库结果 badge、导入/更新/发布对话框。 |
| `kairos_asset` / 运行时 | 只有 `ProjectRecord.library: Option<LibraryProvenance>` 这个可省略、只用于 provenance 的字段；没有 library 模块、资产库索引或「导入」的逻辑，加载不读取 provenance。 |

三个纯计划是这一层最重要的界面（deep module 的三个入口）：

```text
plan_import(library_snapshot, project_catalog, selection, destination, options) -> ImportPlan
plan_update(library_snapshot, project_catalog)                                 -> UpdatePlan
plan_publish(project_catalog, target_snapshot, selection, destination)         -> PublishPlan
```

`options` 只含 `include_source_family` 之类的可选块开关，不是逐依赖的复选框。每个 Plan
里都有：会新增/修改/更新的 GUID、源/目标路径、闭包成员、阻塞项和冲突项。UI 只负责
显示计划、收集选择；**不能自己再实现一遍闭包、冲突或路径规则**。CLI/测试也走同一入口。
执行器只消费已经确认、快照 revision 未变的 Plan。

- **Re-import** 通过 `ImportMode::Reimport(origin)` 复用导入计划器
  （多一个用户选择的目标根，允许结构变化，成员按 GUID 留在当前位置；见 §6.2）。普通
  Import 的「同 GUID、无 base」分支绝不能调用这个模式。
- **依赖声明是新的 editor 契约**：`AssetTypeDependencies` 按 `AssetTypeId` 登记，负责
  从规范值 + `.meta` 离线列出 `AssetRef` 与源文件产物组；snapshot 构建时变成
  `DependencyGraph`。它不是 `kairos_asset` 的 trait；可以跟类型的 editor 侧描述一起
  注册。`loader_dependency` / `process_dependency` 是加载时/路径型输入，v1 不纳入闭包，
  需要它们的类型标 `not_library_safe`。
- **容错扫描是 editor 入口**：库用 `scan_library`（同解析/校验纯函数，产出 entries +
  诊断 + importable），不把 `AssetCatalog::load` 当库扫描器；后者保持整次失败，且不改。
- **索引与内容是两个缝**：`LibrarySource::snapshot` 只交回 `LibrarySnapshot`（索引，
  小、可缓存）；`fetch_content(revision, paths/digests)` 才取字节并返回验证过摘要的
  blob。host 把取回的 blob 放 `Library/asset_libraries/blobs/<digest>`；计划只依赖摘要，
  不依赖「所有字节已在本地」。不要求实现完整镜像。
- **来源**：资产 `.meta` 的 `ProjectRecord.library` 由 editor app 在导入 staging 时写入；
  同一字段保存更新所需的 base/revision/source_base。没有独立账本，也不参与运行时加载。
- `LibrarySnapshot` 内部通过 `Arc` 共享元数据和 GUID、路径、标签索引。刷新替换整个
  实例，写时复制保证进行中的任务仍读取旧实例。宿主用 generation 检查异步结果是否过期。
- 搜索按绑定顺序比较快照实例，结合查询、搜索范围、开关、项目树及来源映射版本缓存命中。
  初次扫描、刷新和失败状态单独投影，只改提示时保留命中和滚动位置。搜索只读内存。
- 不要新造第二个「资产目录」或身份表：索引是 `.meta` 的派生视图，项目 catalog 仍是
  项目内唯一身份表；`.meta` 的 provenance 也不是身份来源。

---

## 10. 边界、失败和 v1 不做

**考虑过的替代**

| 替代 | 为什么不选 |
|---|---|
| 把资产库挂成 named `AssetSource`，用带 source 的 `AssetPath` 直接引用 | 运行时、cook、导出都要随库路径走；删库/断网就断引用。库应当是导入源，不是运行依赖。 |
| 导入时给副本发新 GUID，另外记来源 | 会让项目里的 `AssetRef` 全部指向旧 GUID、每次更新都要批量重写引用；还会把「同一谱系」拆成两个身份。保留 GUID 才能让移动、更新都不动引用。 |
| 把中央索引当权威 / 必须由服务器生成 | 索引是 `.meta` + 内容的派生视图，内容验证不过就拒绝；真相永远是 `.meta` + 字节。 |
| 绑定必须 clone 全库，或者必须启动一个服务 | 企业库可能有几 TB：绑定只取索引，导入只取闭包，按摘要校验；本地目录 + Git 已能走通，服务只加速大库筛选。 |
| 把「资产库」和项目内 `Library/` 都并入统一的空间 | 一个是外部可分享仓，一个是本机派生物；合并后权限、清理、同步语义全乱。只用 `Asset Libraries` 全称，模型上分开。 |
| 导入就全自动跟随库更新 / 尝试自动合并 | 本地修改会被覆盖或要在每个资产类型里写合并器。v1 先做显式、可解释的三方判断。 |
| v1 同时支持 Blender 式 live Link | 需要改运行时解析、cook/导出和跨库依赖的断链语义，值得单独设计。先把 Import/Publish 做成闭环。 |

**v1 不做**

- Blender 式 Link（资产活的、只读引用库）：需要运行时能解析跨库路径、cook/导出带入库
  内容、断库后引用语义——这是另一次模型设计。v1 只有 Import（Append）与 Publish。
- 自动更新、自动合并、按资产类型的三方字段合并；版本求解（semver/依赖冲突求解）。
- 服务端筛选/paginate 的远程索引服务、市场、评分、评论、许可证执行（v1 是取整份索引）。
- 独立 Tag 注册表/分类树/预览图/全文搜索等库元数据；文件 Tag 已在
  [file-tags](../file-tags/README.md) 单独实现。
- 可编译/可执行的代码框架、插件包、Cargo 模块（见 §10.1）。
- 把资产库当项目内目录树、当 named AssetSource 或把库内容自动加入项目 catalog。

### 10.1 代码框架 / 代码模块：v1 资产库不覆盖

**结论：这套设计不能直接支持「从资产库导入一套可编译/可执行的代码框架」。** 资产库的
单位是 **ProjectAsset**：有 `project.asset`、有 `AssetTypeId`、由已注册 loader 加载、
其依赖是 GUID 的 `AssetRef`。代码框架不是这样的资产。当前仓库里 `.rs` 只是
[`FileType` (script)](../../../kairos_editor_core/src/project/file_type.rs) 的显示/用
IDE 打开的家族；它没有项目资产记录、没有脚本运行时、也没有可加载的插件 ABI。即使把
`.rs` 文件复制进来，也只是一堆可编辑文本，不会被执行。

能沾边的只有「**以资产形式存在的代码文本**」：例如 WGSL shader 已有 `shader` 类型和
loader，可像普通资产一样被索引、导入、按 `AssetRef` 引用。但这不能解决「代码框架」：

- 框架通常是一个带目录、入口、多个文件的**包**，不是单个 `AssetTypeId` 的资产；
- 它的依赖多为 `mod` / `include` / Cargo 依赖/路径，而不是 `AssetRef`；
  §5.2 已把只以路径表达的依赖标成 `not_library_safe`，v1 不做路径重写；
- source family 只能挂在普通资产上作为可选项，独立的源码树不是 LibraryEntry；
- 即使能复制，还缺编译器/运行时、engine API 版本约束、加载与卸载的边界。

要支持它，应当单独立 **Code Module / Extension** 设计，不要往 v1 的 Asset 导入计划里
塞。至少要有：模块 manifest（`ModuleId`、版本、engine API 兼容范围、入口、依赖）、
包级文件树而非逐资产 GUID 身份、构建/Cargo 集成（改 workspace 后如何回滚）、编译错误
处理、semver/锁文件、代码合并与升级策略，以及实际的执行机制（编译进同一 crate、
动态库 ABI 或解释器）。资产库可以复用的只有传输层：索引、按内容取回、版本、publish；
身份、闭包、更新冲突的规则都不一样。**建议 v1 把代码模块留给 Cargo 依赖或未来的
Extensions/Package Manager；资产库只负责内容资产。**

**Prefab / Component 的反例（后续追问）**：将来若做 Unity 式 Prefab（Entity 序列化资产），
它引用的组件确实可能是「由脚本提供的组件」。那要拆开看：

- **编译在游戏/引擎里的组件**（今天 ECS 的常规 Component）不需要导入代码。但 Prefab
  不能持久化 `std::any::TypeId` / `type_name` 或运行时 `ComponentId`（都不稳定）；它要存
  稳定的 **ComponentTypeId + 字段 schema 版本**，并确认当前构建注册了这个类型。这类
  “provider” 是编译期能力，不是资产闭包里的文件。
- **脚本提供的组件**（未来要做 Unity 的 MonoBehaviour 式模型时）必须是一等资产依赖：
  Prefab 里的组件存 `ComponentDefinition / script module` 的持久引用（还是 `AssetRef`
  或由 prefab 的依赖声明列出的边），不是文件路径。Prefab 的 `AssetTypeDependencies`
  把这个 provider 标成硬边，于是现有闭包机制自然会把它带进来；Import 也就自动导入
  对应的脚本/模块。
- 但**只有闭包不够**：还要有脚本/模块的注册、加载、执行、卸载与 API/schema 兼容机制
  （以及上节说的包模型）。v1 没有这些，所以不能假装「把脚本文件复制进来就能用」。
  在那之前，Prefab 遇到找不到的脚本 provider 应该阻塞导入（或另行定义显式的
  missing-component 孤儿态），不能静默丢掉组件。

因此将来要做动态组件，资产库的依赖图/闭包**结构**可以沿用（把 provider 作为声明的
hard edge），但必须先有 Code/Module 资产类型与运行时。另：Prefab 自己的依赖声明必须
把 component provider 显式列出——**不能只让 loader 在加载时按字符串去注册表里猜**，
否则 `plan_import` 无法知道要带哪些脚本。**用类型稳定身份而不是脚本路径**；字段/
组件 schema 升级属于组件序列化设计，和资产库的内容摘要/更新是两层。

### 10.2 给未来代码/组件依赖留的缝（v1 不实现代码模块）

已确认 v1 可以先不做 Prefab/脚本组件，但设计和施工要给它们留扩展空间。只留正确的
抽象缝，不预埋空字段、假 asset 类型或半实现 UI：

1. **依赖声明返回带种类的边，不是裸 GUID 列表。** `AssetTypeDependencies` 的接口返回
   `DependencySpec`：v1 只有 `Asset { guid, expected_type }` 这类硬边和 optional 的
   source family 块。将来 component provider / script module 是新的 edge kind（带
   `ComponentTypeId` + schema version，或 provider 的 `AssetRef`）。`plan_*` 遍历的是
   `DependencyGraph`，**不按具体资产类型写 if**；加 kind 只扩 builder/planner 的
   match，不动导入计划的数据形状。
2. **索引和依赖图都是 versioned 的。** 旧 reader 在索引里遇到不认识的 dependency kind
   / entry kind 必须把该条目标 `unsupported` / 阻塞；**不能忽略未知边然后当成没依赖**。
   新能力用索引格式版本升级，不用无类型的任意 map 承载依赖。给一条「未知 kind 必须
   fail-closed」的测试位。
3. **provider requirement 与文件复制清单分开。** `ImportPlan` 里「要满足的能力/提供者」
   与「要复制的资产/文件」是两组数据：编译进引擎的 Component 只需校验当前构建提供稳定
   `ComponentTypeId` + schema version；脚本提供者则解析成库里的一个 asset entry 并加入
   闭包。v1 可以只有资产组为空 requirement；以后加字段不需要重定义 plan 语义。
4. **未来 Prefab 的持久身份规则现在就写死：** 组件存 stable `ComponentTypeId` + schema
   version + provider `AssetRef`（若由脚本提供），**不存** `type_name`、运行时
   `ComponentId` 或脚本路径。provider 本身将来是普通的、有 `.meta`/GUID 的 asset type
   （例如 `script_module` / `component_definition`），所以同一个 `AssetRef` 闭包继续
   能用，不需要给 Prefab 发明另一条 import 通道。
5. **资产类型是注册表驱动、开放集合。** snapshot/index/search/publish 不能只枚举现有
   类型或硬编码 `material`/`texture`；只要 `AssetTypeId` 在编辑器侧登记并给出依赖
   声明，就能走同一套索引、计划、发布。代码模块真正的运行时、模块包格式、semver/
   API 兼容、构建与回滚仍是单独的 Code Module 设计——留缝不等于已经支持它们。

**边界和失败**

- 库目录没了 / Git 不可达：用上次成功的索引快照并显示未更新/不可用；已导入资产完全不受
  影响。`LibraryOrigin` 留作重新绑定同 ID 后恢复。
- 每次 Refresh 都校验清单 ID；不一致时绑定报错、旧快照不冒充当前快照。Fork 必须显式
  生成新 ID，两个同 ID 的 clone 不能同时绑定。
- 两个库拥有同一 GUID：分别显示；Import 不能同时取两份，冲突/选择处理。
- 库刷新与导入/更新计划之间变化：计划记着 snapshot revision，应用前不一致就要求重看。
- 同 GUID 但本地没有 `LibraryOrigin`/base：不能走 Update，也不能静默变成「已导入」。
  只能显式 Attach（同摘要时）或确认替换/另存；替换前保留副本。
- 库更新新增依赖、删除依赖或换 loader/文件种类：标 `Needs re-import`，原地 Update 拒绝
  结构变化，不替用户给新文件挑路径。源文件产物组按整组比较，一组有冲突整组不应用。
- 路径穿越、绝对路径、symlink 越界、Windows 大小写撞名：扫描/计划阶段拒绝。
- 只读库、无写权限、受保护 Git 分支、非 fast-forward：显示失败，不 force，不改本地。
- 导入后再移动 `.meta` / 资产：来源和基线随资产 `.meta` 移动，所以仍找得到；
  更新按 GUID 找到库条目，不把文件搬回原位。
- 只有索引、内容没取回：搜索仍能用；导入时按需取，拿不到就报错；不显示成「已在本地」。
- 内容取回时摘要不符（本地被改/索引过期/远端换包）：中止本次导入并重新扫描/规划，
  不写入半份。
- 发布期间本地再编辑：成功结果只把未变的本地版本标为已同步；不能默默把新改动算进旧发布。
- 不把当前项目根内的目录绑定为库；导入目标不能是顶层 `Library/`、`target/`、隐藏目录
  （catalog 不扫）；v1 拒绝，避免「同一份文件既是项目资产又来自库」。

---

## 11. 里程碑与验收

| 阶段 | 内容 | 能验收什么 |
|---|---|---|
| **M0 契约冻结** | 冻结 EntryDigest v1 的输入/版本规则/golden fixture；`AssetTypeDependencies` 的 `DependencySpec`（带 kind）+ 未知 kind fail-closed 测试位；requirement/副本分开；碰撞矩阵与 update 状态机；容错扫描诊断形状 | 这些是快照与 Plan 的输入；没定就不进入 M1，避免实现各自发明。未来的 provider/script 边不重做数据形状（§10.2）。 |
| **M1 库格式与本地绑定** | manifest、LibraryId、索引/内容分层（snapshot 无字节）、条目摘要/诊断；本地目录 source；共享/本机绑定文件；管理器的最小列表与 Add/Refresh/Remove | 给现有项目加清单后可绑定；绑定不下载全库/不把资产复制进 catalog；移除绑定不影响项目；坏 `.meta` 有条目级诊断；内容在确认后被改会被摘要校验拦住。 |
| **M2 库搜索（2026-12-27 已落地）** | 候选字段抽象、库结果类型、`Asset Libraries` 开关、badge/排序/计数、缓存失效 | 开关关时与今天搜索完全一致；开时库命中追加；搜索中不读盘/不联网；刷新快照后不会用旧命中。 |
| **M3 Import（2026-12-28 已落地）** | 依赖声明图、硬闭包 + 可选 source family、按需取内容并校验摘要、路径映射、碰撞计划、staging 执行、`.meta` provenance 与更新基线写入、自动重名编号、导入进度条、导入预览对话框 | 默认一键导入材质带 shader/texture；带 source 时整组带；导入后删掉库目录仍能加载；移动/改名后仍按同 GUID 加载；同 GUID 碰撞或同 GUID 无来源时文件一个字节不改；不同 GUID 的目标路径冲突自动命名为 `name 1.ext` 且不动源库；导入期间进度条随文件暂存推进。本轮只做普通 Import；Attach/Re-import/Update 与替换确认仍阻塞并归 M4。 |
| **M4 Update / Publish（本地与 Git 远程库，2026-12-28 已落地）** | 三方摘要矩阵、冲突三选（另存副本不改引用）、结构变化判定为 NeedsReimport、批处理；本地库与 Git 分支绑定的同一套发布计划/写入/索引重建、发布后 base 推进 | 本地没改可快进；本地也改必须选；选 Keep Local 后 base 已推进、同一库版本不再作为更新出现；结构变化不被原地 update 猜路径或换 loader（由显式 Re-import 预览处理）；发布新资产后在另一个项目 Refresh 可见；同 GUID 发布更新已有库路径而不是新增；库内 `.meta` 不带项目 provenance；Git 分支发布生成 commit 并 fast-forward push，tag/commit 绑定只读；Git 更新从固定 commit 取内容并校验摘要。 |
| **M5 Git 来源（2026-12-28 已落地）** | 部分取回索引（不 clone 全库）、按需取 blob、commit revision、显式 Refresh；index 写回；branch 才可写、发布 commit/fetch/push 与保护分支/非快进失败的状态；离线 | 两个项目共享一个 Git 库；索引里能看到全部条目但不下载内容；导入只取闭包；发布后另一端能更新；push 被拒时不 force、不进快照、重试重算；搜索不访问网络。 |
| 之后（可选） | 远程服务 adapter、独立 Tag 注册表/分类树、索引服务、live Link 另行设计 | 不在本期承诺。 |

验收时优先用真实库演练一遍 §8.5：绑定 → 开搜索 → 导入 → 改库 → 更新 → 改本地 →
冲突 → 发布 → 另一项目更新 → 断库仍可用。并覆盖重复 GUID、缺依赖、坏快照、非快进 push。
按仓库惯例：改哪个 crate 就 `cargo test-crate <crate>`；跨 crate 变更再
`cargo check --workspace --all-targets`。

---

## 12. 决策状态（第二轮）

**第一轮意见已纳入：**

- **D4 / D5 / D6：通过，按原文。**
- **D3：通过。** 本地目录 + Git 足够完成核心功能，不需要 Kairos 服务器。新增的是
  `kairos.library.index`（生成的元数据索引）这个仓库内文件：绑定只取它，内容按需取，
  所以不要求全量镜像/完整 checkout。服务器以后只做可选的大库筛选/权限/托管发布。
- **D2：有条件通过。** 但 UUID **不保证**不会冲突，真正常见的是复制 `.meta`/fork 造成
  的复制型碰撞。设计不能假定「不存在冲突」：导入前按 `GUID + 类型 + 摘要 + 来源`
  查全项目 catalog，矩阵在 §5.2；真碰撞阻塞导入，不静默覆盖/合并，v1 不自动改 GUID。
  请确认把「碰撞按矩阵处理」视为 D2 的一部分。
- **D1：是术语问题，不是「镜像 vs 按需」的区别。** 我之前说的 D1「不做 Link」是
  **Blender 的 live Link**（场景中的资产本体一直引用原库，不可编辑）。而「把库绑定到
  项目」是 `LibraryBinding`（原 `LibraryLink`）——只是声明「这个项目知道有这库」，
  不导入资产。两者现在分名了。绑定只取索引、导入才取闭包并复制成项目资产；这和
  「拉全库」没有关系，本地库和远程库都走同一规则。

**本轮修订带来的、请你确认的 4 个取舍：**

| # | 建议 | 如果不这样 |
|---|---|---|
| **R1 不镜像** | 索引和内容分离；绑定/搜索取索引，导入时按闭包取内容并按摘要校验；内容缓存可淘汰 | 必须拉全库，几十 TB 的企业库不可用；所以这是本轮改动的主轴 |
| **R2 不做依赖复选框** | 硬依赖闭包默认完整、一键导入；只提供 `include source family` 这样的可选块；取消硬依赖是 blocker，不是选项 | 用户可以造出缺引用的坏资产；库的内容质量交给入口选择/库作者整理 |
| **R3 GUID 碰撞不自动改号** | 同 GUID 不同身份 → 阻塞并展示；同摘要才当同一谱系。自动分配新 GUID 需要改写闭包里的所有 `AssetRef`，v1 不做 | 会造出引用断链或把两个文件混成一个身份；以后可单独立「本地化身份」计划 |
| **R4 编辑器域** | 新 editor-only crate（`kairos_editor_asset_library`）；2026-12-28 修订：来源 provenance 与更新基线全部写进 `.meta` 的 `ProjectRecord.library`（可选字段，不抬 format_version），不保留独立账本 | 旧构建可能忽略 provenance（未知可选字段），源身份仍由 GUID/catalog 决定；单一记录避免账本与 `.meta` 漂移 |

拍板后建议把「资产库 / LibraryBinding / LibrarySnapshot / LibraryOrigin / Import / Publish /
Update」补进 `kairos_editor/CONTEXT.md`（editor 上下文，不是 `kairos_asset` 的术语表），
并对「导入保留 GUID」「资产库不是运行时依赖」「索引/内容分离」写一条 ADR；在拍板前
本文只作为提案，不修改现有术语表和已接受的 ADR。
