# Inspector 与 Texture Inspector 实施及验收计划

**基线 `7ecf300a`。第一轮覆盖 M0～M2，M3～M8 待实施。** 进度及证据见下方第一轮记录。需求编号见 [README](README.md)，设计依据见 [Inspector](inspector.md) 和 [Texture Inspector](texture.md)。里程碑按可独立验证的行为划分，不预设工期。

## 1. 执行顺序

**关联工作**　渲染管线重构已从 M3 拆出，按[独立开工规划](../render-pipeline-refactor/README.md)推进。M3 继续负责编辑与离开保护，M7 保留提交与运行时刷新的集成验收。图编译验证与 M7 的刷新验收分别记录。

```text
公共面板    M0 → M1 实例与布局 → M2 选择与公共信息 → M3 编辑与离开保护
纹理系统    M0 → M4 兼容、转换与校验
集成验证    M3 + M4 → M5 批量表单 → M6 隔离预览 → M7 提交与刷新 → M8 回归
```

M4 仅依赖 M0，可先于 M3 验证。M5 与 M6 使用内存草稿和临时样例。M7 之前不开放 Inspector 的纹理配置写入。实施时每阶段记录提交、实际执行命令、结果、已知限制和需要的平台复测。

### M0　固定旧行为和风险样例

- [x] 固定已有布局 v1、旧纹理侧车规范动作字节、库 EntryDigest、旧加工产物及现有库检查行为。用临时项目副本，不写工作区示例资产。
- [x] 记录现有 Graphics、Project Tag、Asset Library、布局及输入事件相关测试的基线。盘点 Form、Field、Slider、Splitter、Modal、Tag 选择器、共享样式和 Dock 标题槽，记录复用或扩展结论。
- [x] 生成非方形、非预设尺寸、16 位梯度、破损配置、缺失 GUID、重复身份、库来源与并发变化夹具。准备可控制完成顺序、写失败和刷新失败的宿主替身。

**退出条件**：能从相同输入复现旧尺寸、层级数量和摘要；区分原有故障与此次改动引入的问题。

### M1　让布局真正支持多个 Inspector

涉及 `kairos_editor_core`、`kairos_editor_component` 和 `kairos_editor_app`，仅缺少通用槽时调整 `kairos_editor_docking`。

- [x] 改造 LayoutState、LayoutAction/Effect、PanelHost、Viewer、菜单和 Dock 同步。支持 New Inspector、按实例聚焦和延迟关闭。保留普通面板单例行为。
- [x] 实现布局 v1 读取与 v2 往返，覆盖主窗口、浮窗、重复实例、焦点、旧损坏布局和样式更新。
- [x] 实例上下文贯穿标题栏、正文、右键菜单和关闭。验证同字段 Widget ID 及视图状态隔离。

**退出条件**：两个 Inspector 放在不同位置，重启后数量、位置和焦点正确。关闭其中一个保留另一个。Project、Preferences 和 Game 仍保持原打开行为。

### M2　选择、公共信息与引用查询

涉及 core 的 Project 与 Inspector 状态、component 面板、app 的扫描、监听及现有类型声明。

- [x] 统一选择候选、提交和版本检查。接入单选、多选、键盘、搜索、目录导航、重扫、锁定与解锁。
- [x] 迁移现有来源区，复用 Tags 和定位能力。实现空选、未知类型、异类型统计、只读公共信息及错误态。
- [x] 构建项目持久引用正反向快照，支持首次扫描、增量变更、重扫、来源失效和内容解析诊断。锁定实例所有操作从自身目标取值。

**退出条件**：在没有专用 Material Inspector 时也能从材质的公共区找到 Texture 和 Shader，从纹理定位材质。重命名、删除和恢复后结果正确，定位不改变待编辑对象。

### M3 前的边界重构

范围见[职责边界](inspector.md#m3-前的职责边界)。保留 M0～M2 的布局、锁定、标签、多选与只读引用栏行为。

- [x] A　提取全局 Selection。覆盖命令、Project 手势、锁定快照、待解析文件、移动与同路径替换。
- [x] B　让 Project 处理浏览和定位。Ping 可重复触发，保持选区和范围锚点，搜索可以恢复。
- [x] C　按职责组合 Asset Database。复用运行时身份与类型规则，隔离资产库准入和摘要策略，合并标签与引用读取。
- [x] D　用统一资产命令处理文件与标签操作。Inspector 检查绑定，Project 和 Inspector 共用标签选择器和写入协议。
- [x] E　补充[临时项目回归](../../../kairos_editor_app/src/asset_database/tests.rs)、[核心协议测试](../../../kairos_editor_core/tests/project.rs)和[多实例交互检查](../../../kairos_editor_component/tests/panel_host.rs)，独立核查代码和架构。

独立评审和修复记录见[代码质量与架构评审](review.md)。本轮自动验证共 1,326 项通过，7 项忽略。

| 验证命令 | 结果 |
|---|---|
| `cargo test-crate kairos_editor_core` | 336 项通过 |
| `cargo test-crate kairos_editor_asset_library` | 86 项通过 |
| `cargo test-crate kairos_editor_component` | 修复 Profiler 后默认并行运行，550 项通过 |
| `cargo test -p kairos_editor_app --bins` | 354 项通过，7 项忽略 |
| `cargo check --workspace --all-targets` | 通过 |
| `cargo clippy -p kairos_editor_core -p kairos_editor_component -p kairos_editor_app -p kairos_editor_asset_library --all-targets --no-deps --message-format short` | 完成。仍有既有警告，对照基线和迁移前的标签菜单，改动行未发现新增警告。 |

原生窗口交互和帧耗时未做人工验证。

#### Profiler 并行测试复查

`timeline_draws_thread_tracks_with_sample_bars` 与 Preferences 并行时，Puffin 会收集其他线程的 egui 采样，根采样块可能窄于标签绘制门槛。与 Project 并行时，实际调度也会改变三个采样块的相对长度，导致 `zoomed_blocks_are_clipped_to_the_track_column` 的缩放窗口横跨两个块。[布局测试](../../../kairos_editor_component/src/panels/profiler.rs)改用固定时间戳的帧快照，保留实际绘制断言和宿主录制测试。

[录制器](../../../kairos_profile/src/profiler.rs)还修正了跨录制起点的采样偏移。清空或恢复录制时，帧起点、采样偏移与分类耗时统一按当前录制段裁剪。原生 Puffin 导出保留原始流。

后续对照真实录制和固定快照，另有五个失败场景先复现再修复。[录制器测试](../../../kairos_profile/src/tests.rs)覆盖启动期间停止、丢弃首帧后再次使用同一标记。[面板测试](../../../kairos_editor_component/src/panels/profiler.rs)检查宿主清空后 Hierarchy 不再访问旧行，以及切帧当次显示新标记。[图表测试](../../../kairos_editor_component/src/panels/profiler/modules.rs)覆盖工作线程迟交时两个帧区间重叠的情况。保留采样时间，优先命中先提交的帧。

本次复查单独运行 `cargo test-crate kairos_profile` 和 `cargo test-crate kairos_editor_component`，分别通过 29 项和 552 项。前文 1,326 项是边界重构时的历史结果。测试数据选择见[测试约定](../../agents/testing.md)。

### M3　共享编辑机制、离开保护与 Widget

涉及 core、component、widgets、app 及 `kairos_engine` 的通用关闭协商。

- [ ] 实现对象会话、版本化字段操作、Mixed 聚合、逐项 Dirty、Apply/Revert 和部分结果。使用 Tags 验证即时编辑，使用内存草稿验证提交模式。
- [ ] 实现 PendingLeave 模态流程，覆盖重叠选择、关闭 Tab、关闭浮窗、菜单和原生窗口退出。覆盖保存中、迟到回执、外部冲突与重复请求。
- [ ] 落地可调属性行、三态和值输入、可搜索分类选项、整数与双滑块、条件缩进。保持已有调用者行为与样式。

**退出条件**：Cancel 不改变选区、锚点或 Dock。保存失败不离开。两个实例查看同一目标时只生成一次写请求。普通游戏 Layer 的退出行为保持原样。

### M4　纹理设置兼容、生成计划与运行时校验

主要涉及 `kairos_graphics`、app 的库契约和必要的旧 `kairos_editor` 编译兼容点。避免迁移旧编辑器业务。

- [ ] 先在旧样例上验证规范化摘要和读写兼容。引入 Max Size、生成策略、采样范围和解析后的纹理描述，覆盖原有直接加载与显式 Processor 兼容路径。
- [ ] 把格式能力、尺寸计算、压缩块、级数及字节数统一到转换入口。让两条精度路径、统计、序列化与反序列化采用同一计划。
- [ ] 处理 Compare、边框、过滤和设备约束，验证采样类型变化时管线与绑定缓存匹配。补齐最大尺寸候选及自动完整链语义。

**退出条件**：旧资产没有意外输出或库状态变化。改变 LOD 不改变已生成字节，改变 Max Mip Level 正确改变层数。非法组合有可读错误，转换不会产出可提交的空链。

### M5　完整 Texture 表单与批量草稿

依赖 M3、M4。涉及 core 的类型化变更、component 的手写绘制、app 的图形设置适配。

- [ ] 单选加载合法的纹理记录，展示 Original Size、Max Size、格式、Sampler、Mip 和统计。属性平铺，沿用 I5 的布局和样式。
- [ ] 候选格式按设备及对象约束给出原因。支持 U/V/W、条件 Border Color、Compare、两类过滤、各向异性、生成上限及 LOD 范围。
- [ ] 多选仅发送明确触碰的字段，逐对象解析和校验。共同上限、自动值、混合开关和不兼容对象均可解释。验证适配层读写往返。

**退出条件**：单改一个字段不会覆写其他差异。改变一个对象的草稿能在所有查看它的实例中看到。Revert 后所有字段和统计恢复，测试磁盘未变。

### M6　隔离预览与多选网格

涉及 app 的任务、缓存和上传，component 的预览工具栏及 widgets 的通用图像交互。

- [ ] 先接通单图真实转换结果，再做异步去重、代次校验、按字节淘汰与上传预算。处理源替换、取消、极小图、损坏图和关闭释放。
- [ ] 完成通道、透明背景、Fit、1:1、滚轮缩放、中键平移、复位、像素、原图对比、反向 Mip 滑块和统计。
- [ ] 接入可见网格、单图放大与返回。验证不同有效层级、局部失败、批量配置变更和多实例不同视图。

**退出条件**：预览可与引擎逐级转换结果核对，草稿不影响场景和侧车。放大后仍编辑原组选区。反复打开关闭不会无限累积任务或资源。

### M7　逐项安全提交和运行时刷新

涉及 app 项目读写、库写入协调、core 回执和资产重载路径。仅在现有监听或缓存机制不足时调整相关引擎模块。

- [ ] 复用现有暂存与预期摘要校验，按 GUID 解析当前位置，合并最新非目标数据，分别提交各对象。补自写事件、冲突、重试和外部删除处理。
- [ ] Apply 接入真实持久化及离开保护。覆盖批量部分成功、保存中再次修改、锁定交集、Tags 并发和库更新。完成库摘要与已导入基线检查。
- [ ] 确认运行时按已保存版本重新加载、清除相关缓存、更新使用该纹理的材质。区分写失败和刷新失败，验证仅重试刷新。

**退出条件**：源 PNG、GUID、来源和非目标记录不变。重开项目后结果一致，旧引用仍解析。失败对象保留可重试内容，所有需要确认的退出入口均有效。

### M8　完整回归与交付

- [ ] 按以下矩阵验证各路径，补平台差异说明与性能数据。核对旧编辑器兼容测试、Project、Library、Tags、布局和游戏运行回归。
- [ ] 检查正常项目、旧版侧车、断库项目以及带本地与远端库快照的临时项目。远端相关回归使用临时 Git 仓库，避免对外发布。
- [ ] 更新本目录实际状态、验证记录、尚未覆盖的设备和后续事项。报告实现与需求的差异，列出实际变更文件。

**退出条件**：每项验收有结果和证据。设备未覆盖或存在已知限制时明确标注，不将未执行列为通过。

## 第一轮记录

本轮在 `7ecf300a` 之上修改工作区，未创建提交。实现位置和与提案的差异见 [Inspector 设计](inspector.md)。没有迁移项目纹理数据，也没有接入纹理写盘。

### 基线与夹具

- [旧纹理基线](../../../kairos_editor_app/src/asset_library/contracts.rs) 固定 demo_floor 的规范 RON 字节、EntryDigest 和旧产物 BLAKE3。1024×1024、11 级、5,592,404 字节，按旧设置重新读取后逐字节一致。另有 37×13 的 16 位梯度，单轴保留后得到 37×9，并覆盖破损配置。示例只读。
- [临时项目](../../../kairos_editor_app/src/asset_database/tests.rs) 用真实扫描、契约和标签 IO，复制 Material、Texture、Shader、Audio 与 AudioSource，包含无身份文件、目录、重复身份、来源移动和并发替换。通过 Inline 宿主扣留或调换回执，注入刷新失败，写入前替换身份触发部分失败。此处的刷新指索引刷新，纹理运行时重载测试仍归 M7。
- 复用 Project 的标签选择器、文件类型图标、搜索定位和库来源检查。复用 Form 的行样式，未把只读信息塞进 Preferences 的 FormEdit。Dock 原有 Tab 回调缺少布局空间，补通用操作槽。M3 可沿用 Field 数值输入、Splitter 分隔和 Modal，Slider 仍需补整数步进、反向与双端范围。
- 第一轮前执行 core、component、app、graphics 和 asset_library 对应测试。Graphics 89 项通过。app 在基线采集期间加入两条只读纹理测试，旧有用例 331 项通过、7 项忽略。其他基线分别为 core 335、component 544、asset_library 86 项通过。

### 验收入口

| 范围 | 已覆盖的行为 | 证据 |
|---|---|---|
| M1 / I1 | v1 保留副本，v2 结构化 Tab 与焦点，主区加浮窗重启与独立关闭，非法重复和失效焦点 | [布局测试](../../../kairos_editor_app/src/layout/test.rs)、[应用重启测试](../../../kairos_editor_app/src/app.rs) |
| M1～M2 / I1、I3 | 两个 Dock 实例模拟点击 Lock，另一实例继续跟随混选，关闭延迟执行 | [PanelHost 测试](../../../kairos_editor_component/tests/panel_host.rs) |
| M2 / I6 | 锁定后切换全局选择仍检查原库条目，断库和缓存提示，批量标签排除目录，过期锁定操作被丢弃 | [库面板测试](../../../kairos_editor_component/src/panels/asset_libraries.rs)、[项目测试](../../../kairos_editor_app/src/asset_database/tests.rs) |
| M2 / I7 | 正反向、增量失效、乱序、缺失、重复、错误类型、移动和恢复，定位不改选择，搜索可恢复 | [索引测试](../../../kairos_editor_app/src/asset_database/tests.rs)、[Project 面板测试](../../../kairos_editor_component/src/panels/project.rs) |

### 自动验证与限制

在 macOS 上执行 `cargo check --workspace --all-targets` 通过。以下五组最终回归共通过 1,331 项，失败 0 项，按原配置忽略 7 项。

| 命令 | 通过 | 忽略 |
|---|---:|---:|
| `cargo test -p kairos_editor_app --bins` | 341 | 7 |
| `cargo test-crate kairos_editor_component` | 547 | 0 |
| `cargo test-crate kairos_editor_core` | 336 | 0 |
| `cargo test-crate kairos_editor_docking` | 21 | 0 |
| `cargo test-crate kairos_editor_asset_library` | 86 | 0 |

组件回归中 Profiler 的 `zoomed_blocks_are_clipped_to_the_track_column` 曾失败一次，单独复测和整组重跑均通过。后续排查与修复见 [Profiler 并行测试复查](#profiler-并行测试复查)。

停靠、点击与重启恢复已有无头 egui 和临时项目启动测试。原生窗口拖拽、浮窗、高 DPI 显示与实际重启仍需手动复测。本轮未验证 Windows、Linux 或 GPU 预览，也未测量界面性能。

### 第一轮外观调整复测

- 本次调整仅涉及通用 Inspector、共享控件和 Dock 操作区。运行 `cargo test-crate kairos_editor_widgets`、`cargo test-crate kairos_editor_docking`、`cargo test-crate kairos_editor_component` 分别通过 276、21、547 项。`cargo check --workspace --all-targets` 通过。这些回归与前述第一轮验证有重叠。
- [控件测试](../../../kairos_editor_widgets/src/field/reference.rs) 覆盖点击栏内文字、右侧图标以及不可定位状态。[双面板测试](../../../kairos_editor_component/tests/panel_host.rs) 覆盖锁定、引用定位不改选区、混选和打开标签菜单。
- 使用示例资产信息，在无头 egui 中离屏检查了 390、330、245、360 逻辑像素宽度的材质、浅色纹理、窄栏和多选视图。使用临时渲染工具，未做原生窗口截图比对。按[来源说明](../../../Preferences/Textures/inspector/README.md) 在临时目录重新提取，9 张 PNG 与工作区逐字节一致。

两种引用统一为只读圆角样式后复测，Widgets 277 项和 Component 547 项全部通过，工作区全目标检查通过。覆盖 3 像素圆角、平面底色、无输入框边线及双向定位，离屏检查暗色、浅色与窄栏。

### 复测顺序

1. 选 `res/materials/demo_floor.mat`，查看 Dependencies 中的 Texture 和 Shader，点击引用栏定位。Project 应聚焦并短暂高亮，选区和 Inspector 保持原目标。
2. 点击 Tab 右侧 Lock，从 Window → General → New Inspector 打开第二个面板。选择 `res/textures/demo_floor.png`，第二个面板的 Referenced By 应以平面底色和闭锁图标列出材质。点击该栏后 Project 应高亮材质，第二个 Inspector 仍跟随选区并显示纹理。将两个面板分开停靠或保留浮窗，重启后核对位置及焦点。锁定和选区不跨重启。
3. 在临时项目混选文件和目录，核对数量、类型和底部 Tags。添加标签后只有文件侧车变化。删除锁定资产后应显示缺失，恢复原 GUID 后可继续查看。

## 2. 验收矩阵

| 编号 | 场景与输入 | 可观察结果 | 主要验证层 |
|---|---|---|---|
| I1 | 两个实例，一锁定一跟随，移动、重选和重启 | 独立视图，身份稳定，重启恢复布局且不会恢复旧草稿 | core + Dock 往返 |
| I2 | 两实例分别编辑 A/B 和 B/C，同名字段为 Mixed | B 共享，改值只影响显式目标字段，未触碰行不写入 | reducer + UI |
| I3 | 选择 PNG、材质和目录 | 类型统计正确，文件标签可批改，无纹理专属预览 | UI |
| I4 | 切换、解锁、关闭、退出，依次覆盖三个选项和保存失败 | 取消无副作用，失败留在原处，全成功只继续一次 | reducer + 原生窗口 |
| I5 | 窄面板、浮窗、高 DPI、键盘和主题切换 | 工具栏与操作可达，分隔条稳定，无状态串用 | UI |
| I6 | 锁定资产后改全局选区，再操作 Tags 和 Check for Updates | 作用于锁定资产，过期或离线有提示，标签不顺带提交草稿 | app 临时项目 |
| I7 | demo_floor.mat → demo_floor.png、demo.wgsl；另测 Audio → AudioSource | 双向定位正确，未加载也可查。引入错误类型、缺失、重复 GUID 和快照过期后可诊断 | 索引 + app |
| T1 | 3000×2000、超 4096 的旧原图、单轴为 0、旧拉伸、512×256 小图 | 正确舍入、不放大小图、旧语义仅在明确改尺寸时切换 | graphics |
| T2 | white.png 2×2 配 4×4 压缩块，另测非对齐及设备未启用 | 禁用原因明确，无空链或 GPU 校验错误。搜索和 bpp 正确 | graphics + 设备 |
| T3 | U/V/W 不同、Compare、Border、Nearest 配高各向异性 | 保留三轴，非法组合不可提交，有效设置与绑定匹配 | 表单 + 设备 |
| T4 | demo_floor.png，完整 11 级 → LOD 2–8 → 最高生成级 8 | 仅改采样时仍 11 级，限制生成后 9 级。预览滑动不置 Dirty | graphics + reducer |
| T5 | 带 Tags 和来源的纹理，改过滤、外部并发写、两项中一项失败 | 只写目标配置，成功与失败分开，摘要与库检查符合预期，刷新可重试 | 宿主集成 |
| T6 | demo_logo.png、kairos_texture.png、16 位梯度和快速连续输入 | Alpha、像素、Mip、缩放、原图比较正确，乱序回执不覆盖新图 | 转换对照 + UI |
| T7 | demo_ball_coral.png、demo_floor.png、white.png 混合尺寸网格 | 按图限制层级，可放大返回，批量范围不变，错误局限于单格 | UI + 任务调度 |

### 性能与可靠性记录

使用固定机器和相同工程记录冷启动、热缓存、多选网格滚动、连续拖动滑块、反复切换与关窗。采集 UI 帧耗时分位、首张可见时间、队列深度、峰值 CPU/GPU 缓存字节、命中率、取消数和重扫读量。先取 M0 基线再确定数值预算。硬性检查包括绘制路径无文件 IO 和编码、过期结果不展示、资源受预算约束、单文件变化不重复扫描全部像素、关闭后可回收。

### 后续验证命令

遵循 [仓库测试约定](../../agents/testing.md)。应用为纯二进制 crate，采用仓库文档中为它指定的测试命令。每轮只选择实际改动的 crate；下游依赖受影响时追加工作区编译检查。GPU 绑定、原生退出、预览交互另需真实设备验证。

```sh
cargo test-crate kairos_editor_core
cargo test-crate kairos_editor_component
cargo test-crate kairos_editor_widgets
cargo test -p kairos_editor_app --bins
cargo test-crate kairos_graphics
cargo check --workspace --all-targets
```

若改动其他 crate，同样按名称单独测试，例如 kairos_engine、kairos_asset、kairos_editor_docking、kairos_editor_asset_library 和旧 kairos_editor。

## 3. 回退与待验证决策

- **布局**：v2 往返及旧布局恢复先在临时副本验证。回退旧程序时恢复 v1 副本，保留 v2 文件待恢复。
- **资产**：不批量改写项目，不在浏览时迁移。新字段一旦写出，旧程序未必能读。实施前用项目副本验证版本互操作；回退时基于提交前记录逐项核对当前版本，禁止覆盖后来修改的 Tags、来源或内容。不能无损降级时保留新文件与兼容读取器。
- **优先验证的提案**：新增纹理默认 4096、旧尺寸的只读提示、Full 与固定上限的交互、最后一个查看者离开时确认、网格跨不同层级的规则。任一调整同步更新需求、设计和测试。
- **不在此次执行**：旧版其他 Inspector 迁移、整套反射或插件机制、统一历史栈、递归依赖图和额外纹理类型。
