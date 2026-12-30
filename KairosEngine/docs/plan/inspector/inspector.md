# Inspector 技术设计

**第一轮已落地 M0～M2。** 对应 [I1–I7](README.md)，纹理细节见 [Texture 设计](texture.md)，验证顺序见[实施计划](implementation.md)。后续章节保留完整设计目标，当前实现边界以本页第一轮说明和实施计划的勾选项为准。

## M3 前的职责边界

| 模块 | 持有状态 | 对外约定 |
|---|---|---|
| [Selection](../../../kairos_editor_core/src/selection.rs) | 已提交的目标、主项、来源与版本 | 由 Project 手势或编辑器命令更新。资产使用 `kairos_asset::project::AssetIdentity`，普通文件、文件夹使用类别和项目相对路径。目录树先到时允许等待身份，索引发布后再核对。 |
| [Project](../../../kairos_editor_core/src/reduce/project.rs) | 目录快照、活动目录、展开、范围锚点、浏览和高亮 | 根据树或内容顺序生成候选，行选中状态是全局目标的路径投影。通用 Ping 展开、聚焦和高亮，保留选区、主项和范围锚点。系统文件管理器的 Reveal 是另一条命令。 |
| [Asset Database](../../../kairos_editor_core/src/asset_database.rs) | 记录、索引、变更集合、标签和文件操作编号 | 组合查询和命令。面板发送 `AssetAction`。通过借用工作区的树、根目录及文件规则做检查，沿用 `ProjectEffect` 作为宿主文件任务协议。 |
| [Inspector](../../../kairos_editor_core/src/inspector.rs) | 每实例的跟随或锁定、绑定版本 | 跟随全局 Selection 或解析独立锁定快照。只发送带绑定的意图。关闭实例清理锁定状态。无权提交另一个面板的选择。 |

[协调入口](../../../kairos_editor_core/src/reduce/assets.rs) 在文件操作成功后同步目标、锁定和来源的路径提示，再由宿主重扫目录。文件夹和普通文件没有持久 GUID，只有编辑器确认的移动才能准确重映射，外部删除后原路径出现同类普通文件时无法辨别两者。资产按 GUID 和类型重新解析，原路径上的不同资产不会继承选择或锁定。重复身份保留诊断并禁止写入。锁定对象缺失时保留快照，恢复同一身份后可以继续使用。

- [记录与双向引用](../../../kairos_editor_core/src/asset_database/records.rs)、[刷新计划](../../../kairos_editor_core/src/asset_database/refresh.rs)、[来源合并](../../../kairos_editor_core/src/asset_database/origins.rs)、[标签](../../../kairos_editor_core/src/asset_database/tags.rs)和[文件操作](../../../kairos_editor_core/src/asset_database/operations.rs)分别维护自己的规则。目录扫描和记录读取分两步，后者不再发起目录遍历。同一次侧车读取产生身份、来源、引用和标签更新。校验代次和完整路径集后发布，期间已经确认的标签写入优先于较早的读取。
- [类型声明](../../../kairos_editor_app/src/asset_database/types.rs)共享加载器设置校验与持久引用提取。[资产库适配器](../../../kairos_editor_app/src/asset_library/contracts.rs)独立决定允许入库的类型、依赖契约与摘要。运行时严格目录、资产库在启动和事务中使用的全项目记录校验仍独立于可忽略、可截断的编辑器目录树，保留视图范围之外的来源。
- 本次不增加纹理属性、预览、草稿、离开确认或撤销栈。下文出现的会话及离开保护描述后续阶段。

## 第一轮实现边界

- [LayoutState](../../../kairos_editor_core/src/state.rs) 分配实例，布局 v2 按完整 ID 往返。[PanelHost](../../../kairos_editor_component/src/panel/host.rs) 依照 ID 构造、移除和同步样式。同类实例只贡献一份 Preferences 页。[Dock](../../../kairos_editor_docking/src/viewer.rs) 为活动 Tab 留出通用的尾部操作区，Lock 按钮由 Inspector 绘制。关闭在最终 UI pass 派发实例意图，下一次宿主同步移除。浮窗仍由 Dock 枚举其中的 Tab，合并离开确认留给 M3。
- [Project 选择](../../../kairos_editor_core/src/project/selection.rs) 借用项目树，用 ProjectView 计算候选。Tree、Content 和 Navigate 共用此入口。[InspectorState](../../../kairos_editor_core/src/inspector.rs) 管理绑定，跟随实例直接读取已提交选区，锁定实例保存目标。绑定携带实例 ID、选区或锁定版本和扫描代次。项目切换边界是同一生命周期内的 EditorState 与 ProjectService，重启不跨服务投递回执。尚无运行时换项目入口，也未引入独立的 ProjectEpoch。
- [Records](../../../kairos_editor_core/src/asset_database/records.rs) 随已接受的目录扫描生成读取请求。[后台任务](../../../kairos_editor_app/src/asset_database.rs) 读取文件统计和侧车，按类型契约只为需要提取边的资产读取正文。普通监听事件仅补读变化与新增项，手动刷新、库导入与更新或事件丢失触发全量读取。旧任务取消后待处理路径仍保留，直到同一代次的完整批次发布。缺失目标的入边保留，身份恢复后可重新解析。来源变化同步到已有的 ImportedAssets。
- [公共区](../../../kairos_editor_component/src/panels/inspector.rs) 为单选展示身份、文件统计、直接引用及适用的库来源，混选展示统计和清单。引用定位会聚焦 Project、暂停搜索并短暂高亮，保留恢复搜索入口。底部标签使用现有三态选择器及 Asset Database 写入流程。写前检查最新侧车中的身份，支持已有的部分成功回执。跨操作的暂存与事务仍归 M7。
- [只读引用栏](../../../kairos_editor_widgets/src/field/reference.rs) 复用 Field 字体和配色，仅向面板返回点击响应。直接依赖和反向引用共用平面底色与闭锁图标。引用栏圆角最小为 3 个逻辑像素，沿用主题中更大的圆角值，键盘焦点轮廓与底色保持同一弧度。未解析的引用显示警告和原因，不提供定位。面板宽度不足 280 逻辑像素时，引用值单独占行。公共信息、来源和引用共享列宽与斑马纹，折叠标题沿用 [Form 的标题行](../../../kairos_editor_widgets/src/form.rs)。锁图标按 Dock 标题栏底色选择，标签与引用栏闭锁图标跟随正文主题。见[提取来源](../../../Preferences/Textures/inspector/README.md)。

## 1. 数据流与职责

沿用 [ADR 0008](../../adr/0008-editor-ui-architecture.md) 与 [ADR 0009](../../adr/0009-editor-panel-host-and-viewport.md) 的设计方向，以已落地的 [root reducer](../../../kairos_editor_core/src/reduce.rs)、[Frame / UiOut](../../../kairos_editor_component/src/frame.rs) 和 [EditorApp](../../../kairos_editor_app/src/app.rs) 为接入点。继续在最终 UI pass 提交意图。每次加载、预览、保存和索引更新都由逻辑层发起，宿主异步执行，结果回到 reducer 验证。

```text
Project 选择手势 ──→ 候选选择 ──→ 离开检查 ──→ 提交选择与实例绑定
                                     ↑               │
锁定 / 解锁 / 关闭 / 退出 ──────────┘               ↓
查看状态（每实例） + 公共信息 + 编辑会话（每对象） + 宿主预览句柄
                          ↓ Frame
             Inspector 外框 + 类型属性与预览
                          ↓ UiOut
     Action → reduce → Effect → 宿主任务 → 结果 Action
```

| 落点 | 拥有的数据与操作 | 不进入该层的内容 |
|---|---|---|
| `kairos_editor_core` | 选择投影、实例绑定、编辑会话、字段变更、校验状态、离开保护、任务代次、不可变引用索引 | 文件读取、egui、World、像素与 GPU 资源 |
| `kairos_editor_component` | Inspector 外框、公共分区、手写类型表单、实例内滚动/分隔/预览交互，收集意图 | 直接写盘、转换图片、依赖 Project 面板实例 |
| `kairos_editor_widgets` | 受控表单、Mixed、滑块、可搜索选项、图片视图交互 | GUID、标签写入、纹理格式策略 |
| `kairos_editor_app` | 执行读写、扫描、转换和上传，维护缓存、任务、设备能力快照，驱动重载 | 决定 Dirty 和确认框流程 |
| 资产与图形模块 | 类型化加载、身份解析、转换规则、实际采样和资源失效 | Inspector 状态与 UI |

**类型扩展。** 外框按空选、公共摘要、同类型和异类型决定布局。类型入口只接收目标快照、可用能力、当前实例视图及意图输出，提供属性区和可选预览。首个内置映射由稳定 `AssetTypeId` 选择 Texture，普通文件按文件族给通用摘要。注册表不持有编辑状态。先用内部静态映射和类型化变更，后续可增加默认反射绘制或用户自定义入口，无需改外框、锁定或离开机制。避免把 World、磁盘路径解析和 on_exit 回调带进每种绘制器。

## 2. 选择与身份

[ProjectView](../../../kairos_editor_core/src/project/view.rs) 保留相对路径投影、活动目录和范围锚点。[ProjectTree](../../../kairos_editor_core/src/project/tree.rs) 的 NodeId 只在当前树有效。保留 Project 自己的手势语义，提供带来源和版本的已提交选择快照，未来 Hierarchy 可发布另一种目标。

| 键或状态 | 用途 |
|---|---|
| ProjectEpoch | 打开项目时产生的会话代次，区分相同 GUID 在不同项目及重开后的回执 |
| TargetKey | 项目资产采用 (epoch, GUID)，类型作校验条件；无资产身份的文件或目录采用 (epoch, RelPath, 类别)，只提供适用的公共操作 |
| SelectionSnapshot | 来源、选择版本、已去重目标、显示顺序和主项。路径通过当前索引解析，不保存 NodeId |
| InstanceBinding | 按 PanelInstanceId 存 Follow 或 Locked(snapshot)。按需计算草稿被哪些实例引用 |
| EditSession | 每个可编辑 TargetKey 唯一。共享基线、草稿、版本、提交和错误。重选、排序或切换 Tab 不重建 |
| ViewState | 每实例拥有视图。放大网格单张只改这里，不改变选区。离开后释放查看资源 |

1. 将 [Select、SelectContent、Navigate](../../../kairos_editor_core/src/project.rs) 等改变选择的用户动作拆出纯计算步骤，重用原范围、排序、锚点和活动目录规则。生成小型候选变更，避免为一次点击克隆整棵树。
2. 用候选选择计算所有 Follow 实例下一组目标，Locked 保持原绑定。相同身份跳过加载。多选交集复用会话。元数据尚未确定时展示加载态，完成后核对 epoch、选择版本和文件身份，禁止按后缀猜测写入目标。
3. 通过第 4 节保护后一起更新 Project 选区、活动目录、锚点和检查目标。Cancel 不需要回滚已绘制的新选择。搜索定位、键盘、清空、创建后选中等入口覆盖同一规则。
4. 已完成的后台移动、删除、重扫不可暂停。重命名走 GUID 重解析；普通路径按已知移动结果改写。缺失、类型改变、重复 GUID 或同路径换身份时，锁定视图标明失效，脏草稿保留为可查看的冲突项，禁止自动重绑/重建文件。恢复原身份后重校验。明确放弃才能释放孤立草稿。空目录、未知文件和缺少合法 Load 的 PNG 不自动创建资产记录。

### 2.1 跨模块请求与回执

以下为拟议的操作协议。通用请求带项目代次与请求编号；实例相关请求还带实例 ID 和绑定版本。提交类操作由共享会话持有，不能因某个实例被销毁而丢弃写盘事实。

| 触发 | 宿主工作与回执 | reducer 接受条件 |
|---|---|---|
| 首次查看或外部内容变化 | 按身份批量读摘要和设置，返回每项版本或错误 | 仍在当前项目、同一目标、同一读取代次；较新的草稿不被读覆盖 |
| 修改字段 | 解析有效尺寸和约束，返回诊断和预览计划 | 字段变更的目标与编辑版本仍有效 |
| 查看某级或某种通道 | 订阅缓存并请求缺失图，返回就绪标识或失败 | 实例、查看版本、内容键均匹配；像素只留在宿主 |
| Apply | 每目标一次受保护的写，回执带提交号、写入版本及规范快照 | 匹配在途提交，按当时提交的版本更新 saved；不能因后续编辑而忽略成功落盘 |
| 重载 | 触发或观察相同资产版本的刷新，返回运行时结果 | 对应该目标最新持久化版本，旧错误不得覆盖新成功 |

### 2.2 建议模块落点

全局选区归 selection，实例绑定及后续编辑会话归 inspector，布局归 layout，引用查询归 asset_database。component 的 `panels/inspector.rs` 保留面板注册和外框，将公共区、类型表单和预览拆到同名目录。app 的 `effects.rs` 只路由任务；具体项目索引、侧车事务和纹理预览分别放入 asset_database、共享写入逻辑及宿主预览模块。用真实请求和回执测试这些入口，避免为了单个类型预建插件框架。

## 3. 多实例与布局迁移

重构前 [LayoutState](../../../kairos_editor_core/src/state.rs) 的 open 按 PanelId，focus 按 PanelInstanceId。[PanelHost](../../../kairos_editor_component/src/panel/host.rs) 按 kind 同步并分配 serial。[viewer](../../../kairos_editor_component/src/panel/viewer.rs) 关闭时按 kind 发消息且立即移除 Tab。[布局 v1](../../../kairos_editor_app/src/layout.rs) 保存名称字符串并拒绝同名重复。仅复制 Tab 会同时破坏关闭和恢复。

- 建议由 LayoutState 统一分配实例 ID，持有打开实例集合和焦点。PanelHost 按完整 ID 做增删，仅负责构造。保留按 kind 查询和聚焦入口，普通面板维持单例。Inspector 菜单增加 New Inspector。Show/Focus 优先最近聚焦实例，无实例时创建。单实例关闭只影响目标 ID。
- Viewer 调用面板时通过实例上下文传 ID，egui 控件 ID 叠加实例、目标及字段路径。检查 `id_of(kind)`、皮肤替换、聚焦、浮窗和菜单调用者，主题变化同步同类全部实例。优先复用 Dock 标题栏扩展；若缺少操作槽，仅向 docking 增加通用槽，Lock 动作仍在 component。
- Inspector Tab 请求关闭先返回 `CloseResponse::Ignore` 并提交实例关闭意图。通过保护后由宿主按 ID 同步移除，无需再次调用关闭回调。关闭浮窗需一次收集全部受影响实例。菜单关闭、Toggle 和窗口关闭不得绕过保护。
- 建议布局 v2 保存结构化 `{kind, serial}` 的 Tab 与焦点。先以 v1 规则校验旧布局，再为合法的每个 kind 分配唯一实例，保留停靠树、顺序、浮窗和 Project 分隔。v2 检查重复 ID、非法单例重复和失效焦点，分配器避开已恢复 ID。恢复成功并发生布局写回时才升级，保留可回退的 v1 副本。延续布局约定，不持久化选区、锁定对象、草稿或会话视图。

## 4. 编辑会话与离开保护

### 4.1 字段写入

`FieldValue<T>` 区分统一值、Mixed 和不可用；另传只读原因及错误。空输入、混合态与字段值 None 有不同语义。UI 发出的字段变更附带实例、目标快照版本、字段和新值。过期交互不得写给新选区。按字段逐对象合并，不复制第一项的整份设置。依赖联动必须能列出受影响字段，无法无损处理时显示原因，避免在绘制时改值。

- **Immediate** 直接派发领域编辑动作。Tags 复用 `SetTagRequested` 与完成回执验证这条路径，失败显示该领域错误，不把纹理草稿一并提交。未来实时材质和组件可决定何时持久化。
- **Apply / Revert** 保存 `saved`、`draft`、`editRevision`、来源版本、字段错误和在途请求。Dirty 按语义差异计算，与加载、预览、写盘和刷新状态正交。Revert 使过期预览失效。直接点击 Apply/Revert 作用于当前选区共享会话，所有查看者同步。

| 事件 | 状态变化 |
|---|---|
| 加载成功 | 无草稿时建立基线。已有草稿遇到外部设置变化进入冲突，不覆盖编辑 |
| Apply | 固定逐对象提交快照与请求号，校验通过的脏项独立写入。相同对象已有在途写入时合并等待，禁止重复提交 |
| 保存成功 | 以提交快照更新 saved。若等待期间又修改，保留较新的 draft，重新比较 Dirty。另发运行时刷新请求 |
| 保存失败 | 不改变 saved 和 draft，保留诊断与重试入口。其他对象独立完成 |
| Revert | 无在途写入时恢复 saved。遇外部冲突时明确提示重新读盘，不能用过期基线覆盖磁盘 |
| 外部删除或替换 | 只读冲突，保留原草稿；仅允许在原身份恢复后重试或明确放弃 |

### 4.2 一个待完成操作

建议以“最后一个查看者将离开”为确认条件。对所有实例计算变更前后覆盖集合，取即将失去最后查看者的 Dirty 对象并去重。退出涵盖所有脏项、孤立会话和在途保存。主动删除或覆盖目标的命令即使仍有锁定实例也要保护该目标。若操作外部已发生，按冲突处理。

```text
请求 → 计算计划 → 无风险 → 执行一次
           └→ 有风险 → PendingLeave(原因、候选变更、目标版本、受影响集合)
                           ├ Cancel → 丢弃计划
                           ├ Revert → 逐项恢复 → 重验计划
                           └ Apply  → 等待逐项结果 → 全部干净后重验计划
                                                 └ 失败或新编辑 → 留在原处
```

- 示例：A 跟随 X、Y，B 锁定 Y。两项都脏，A 改选 Z 时只询问 X。Cancel 保持 A 和 Project 原选区。Revert 不撤销 B 仍在编辑的 Y。若 A、B 都跟随，只弹一次并列出 X、Y。
- 等待期间冻结该次导航，忽略重复离开请求，仍接收后台回执。已在写盘时先等结果，不允许 Revert 假装取消已提交的 IO。继续前重验目标、选区和布局版本，失效则提示并留在当前有效上下文。失败后重试只提交仍脏的项。
- [应用退出 reducer](../../../kairos_editor_core/src/reduce/app.rs) 当前直接发 Quit。[引擎窗口事件](../../../kairos_engine/src/runtime.rs) 收到 CloseRequested 后直接 shutdown，单靠 [编辑器 Layer](../../../kairos_editor_app/src/host.rs) 的 consumed 无法阻止。建议增加通用可延迟关闭的 Layer 决策，默认保持现状。编辑器将原生关闭和菜单退出汇入 QuitRequested，获准后由已有 FrameOutput 送出最终关闭。on_exit 仅清理，不在那里弹确认。强制终止不承诺恢复。

## 5. 项目级 References

按 [ADR 0021](../../adr/0021-project-asset-records-and-references.md) 的身份规则和 [ADR 0022](../../adr/0022-single-meta-and-runtime-artifacts.md) 的单文件布局，查询**已保存的项目直接引用**。运行时加载句柄、库条目来源、文件路径和加工依赖不计入。

1. 在宿主共享[类型模块](../../../kairos_editor_app/src/asset_database/types.rs)中的类型声明和持久引用提取函数。Material 指向 Shader 和可选 Texture，Audio 指向 AudioSource。Texture 等已声明无边的类型无需为查询读取完整像素。未知类型标记覆盖不足，不能将解析失败显示成零引用。
2. 初次项目扫描完成后按项目有效文件集后台读取最小记录，建立 `GUID → 候选路径与类型`、`路径 → 身份`。对有引用的类型解析值文档，建立 `源 → (目标 GUID, 期望类型)` 和 `目标 GUID → 来源集合`。同方向显示按资产去重，保留未解析的边以便目标恢复时重新解析。重复 GUID 不任选其一。
3. 版本使用项目代次、扫描代次及文件变更序号。监听项目文件和侧车更新、编辑器写入、移动删除、导入和库更新。改变源时撤下旧边及反向项，再加入新边。目标身份改变时重新解析入边。树版本不变的内容改写仍需更新。事件丢失或全量重扫时重建；旧结果不能覆盖新事件。
4. 发布只读快照或增量，区分构建中、可用、不完整、失效及逐项诊断。无目标显示 GUID 和期望类型，类型错误并列显示实际类型。正反向在同一版本发布。显示名称和路径及时随重命名刷新。
5. 定位时重查 GUID，调用 Project 的 `Ping` 并给目标短暂高亮，必要时聚焦 Project。保持选择、锁定和草稿。搜索过滤遮挡时提供可恢复的定位视图。无唯一目标时禁用定位。

## 6. 公共区和 Widget

- 从现有 Inspector 提取库来源区，保持 [ADR 0023](../../adr/0023-editor-only-asset-libraries.md) 的显式检查、同源范围和旧结果失效。所有操作取当前实例绑定的对象，锁定时不能误用全局 Project 选区。断库不影响本地纹理编辑。
- Tags 沿用 [ADR 0024](../../adr/0024-file-tags-in-meta-derived-index.md) 与项目派生索引。提取既有选择器中可复用的多选逻辑。标签、库更新与 Texture Apply 的写入协调见 [Texture 设计](texture.md)。
- 优先组合 [Form](../../../kairos_editor_widgets/src/form.rs)、[Field](../../../kairos_editor_widgets/src/field.rs)、[Splitter](../../../kairos_editor_widgets/src/splitter.rs)、[Modal](../../../kairos_editor_widgets/src/modal.rs)。沿用 Frame 样式。先盘点表单对样式编辑的耦合，复用行布局和控件，不把业务草稿转成 Preferences 数据。
- [Slider](../../../kairos_editor_widgets/src/slider.rs) 当前以归一化浮点数工作。保留已有调用约定，扩展离散步进、方向映射和键盘单步，双滑块共享轨道样式、独立焦点及键入逻辑。分类搜索列表只处理选项、键盘选中、禁用原因及提示；格式兼容由纹理规则给出。
- 所有编辑控件必须能区分“未触碰混合值”和“主动填写与第一项相同的值”。检查窄面板、缩放、中文标签、键盘焦点、拖动越界与滚轮传播。
