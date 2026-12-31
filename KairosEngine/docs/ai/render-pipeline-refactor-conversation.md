# 渲染管线重构：架构讨论与待决问题

2026-12-31 · [开工规划与验收](../plan/render-pipeline-refactor/README.md) · [下一会话从 RenderPipeline 与 ECS 开始](./render-pipeline-refactor-next.md) · [第 19 轮起的本次问答](#turn-19)

**第 27 轮结论**　整帧直接用 `GraphicsGraph` 建图，多个一次性 `GraphicsCommand` 共享图内资源身份。第一批可独立推进录制与离线图编译。管线怎样接入 ECS、怎样复用到 Scene View 尚未决定。本次只整理讨论和规划，尚未实施。

第 9～18 轮基于 `ddf23cc2`，保留[当时的单帧流程与架构图](../research/render-pipeline-current.md)。第 19 轮开始时为 `b37a1c61`，交接复核至 `b0ff4913`。[资产表示第一轮](../plan/asset-system-extension/README.md)已落地。下方历史回答中的候选分期、投票字母和接口示例按各自轮次理解。

## 已对齐的方向与边界

- **GraphicsGraph。** [第 11 轮](#turn-11)的 B 确定了完整 FrameGraph 的定位，处理 Pass 依赖、资源读写、编译、临时资源生命周期和执行计划。持久资产、材质与 Pipeline 特化另行组织。
- **ECS 与跨帧并行。** 复用 System、Resource、Schedule，避免集中式 Manager。用户希望考虑 CPU 游戏逻辑与渲染跨帧并行，倾向[方案三](#turn-12)，由主 World 向独立渲染执行环境移交所需数据。第二个 ECS World、是否保留正式单线程模式等细节仍需验证。
- **运行时刷新。** 延续 [M3 的前提](./m3-render-pipeline-conversation.md)。点击 Play 时等待影响运行的提交和刷新，成功后自动启动。Play 期间允许异步 Apply，准备新版本时继续使用旧版，安全帧边界切换。渲染重构已从 Inspector M3 拆出。
- **与资产侧的分工。** [AssetSystem 扩展](./asset-system-extension-conversation.md)处理共享身份、表示的独立驻留和强引用。渲染侧负责 GPU 准备、兼容性检查、帧内可见版本和安全回收。不能因 Game 面板关闭就无法完成刷新。

## 本次决策与修正

| 议题 | 截至第 27 轮采用的方向 | 依据 |
| --- | --- | --- |
| 可编程范围 | Forward、Forward+、Deferred 等内置管线和用户管线走同一套公开图形抽象。按需扩展引擎抽象。暂缓管线资产化。 | [19](#turn-19) · [20](#turn-20) |
| Camera 和编辑器 | 游戏通常由一条管线组织多个相机，包括共享资源、叠加和简化路径。Game 复用游戏行为，Scene 可追加 Gizmo、Outline，预览与 egui 可独立录制。 | [20](#turn-20) |
| 抽象层次 | 场景绘制与低层图形指令分层。ECS 准备数据并参与扩展，管线显式组织任务，图根据声明编译。具体指令存储、扩展机制待定。 | [20](#turn-20) · [21](#turn-21) |
| 录制 B2 | 先声明访问，再同步录制抽象指令，延后生成 GPU 指令。用 Rust 限制当前 Pass 可访问的资源。高层队列与绑定集合涉及的图资源也必须在编译前可见。 | [21](#turn-21) · [22](#turn-22) · [23](#turn-23) |
| 队列和合批 | 保留 RenderQueue，排序可关闭、策略可配置。保持顺序与允许重排须区分。编译前收集需求，编译后按存活 Pass 准备绘制、排序和合批，不得追加未声明的图依赖。具体策略枚举尚未定稿。 | [21](#turn-21) · [22](#turn-22) · [23](#turn-23) |
| 版本化 | **第 25 轮取代第 24 轮的内外两套语义。** 公开接口和图内部统一使用逻辑版本。图版本、资产 revision 和物理 GPU 分配分别管理。 | [五个场景](#turn-23) · [24](#turn-24) · [25](#turn-25) |
| 访问与更新 | 对 GraphTexture、GraphBuffer 采用 Rust 共享借用读取、消耗所有权写入并返回新版本的方向。无需单独复制一套 TextureRef。Pass 内权限类型仍有独立用途。录制完成后保存 ID 与访问记录。 | [25](#turn-25) · [26](#turn-26) |
| 成本控制 | 禁止图隐式插入 Copy、Blit、Resolve、Mipmap、格式转换或其他 GPU 工作。允许合法重排、裁剪、资源复用和等价合并。旧内容若无法通过调度保留，报告冲突，由管线显式复制或改用不同输出。 | [24](#turn-24) · [25](#turn-25) |
| 建图与生命周期 | 多个 Command 独立录制、共享整帧命名空间、一次性提交。**GraphicsGraph 直接提供构建入口，取消 GraphicsFrame。** 跨帧指令复用留给将来的 GraphicsBundle。 | [25](#turn-25) · [26](#turn-26) · [27](#turn-27) |

**尚未决定**　[第 27 轮末尾](#turn-27)提出的 Trait、单个 System、Plugin 组织的 System 集合仍是三个候选。用户在此处要求先保存交接。此前对“ECS 与显式编程结合”的选择不等于选定了 Plugin。第 22 轮只验证过独立 Rust 小原型的借用约束，未验证完整引擎、跨线程或 GPU 执行。

## 源码走读入口

1. [redraw](../../kairos_engine/src/runtime.rs#L294) 依次调用更新、宿主录制、建图和呈现。[Extract](../../kairos_graphics/src/extract.rs#L36) 生成视图列表，[执行 Pass](../../kairos_graphics/src/render_pipeline.rs#L602)仍直接读取同一个 World 的资产。
2. 对照[建图](../../kairos_graphics/src/graphics_graph/graph.rs#L29)和[执行顺序](../../kairos_graphics/src/render_pipeline.rs#L464)，用有共享前驱的菱形图检查顺序。另需核对 Pass 合并是否保留 VP、附件语义，以及实例分组是否改变顺序敏感绘制。
3. 对照 [PipelineKey](../../kairos_graphics/src/render_pipeline.rs#L52) 与[实际创建参数](../../kairos_graphics/src/render_pipeline.rs#L1109)，检查纹理布局、颜色格式和深度目标的兼容条件。
4. [宿主](../../kairos_editor_app/src/host.rs#L468)追加 Game 和 egui 命令。[GameViewHost](../../kairos_editor_app/src/game_view.rs#L55)轮询上次回传的纹理句柄。区分资产写回、GPU 可用、面板采样三个时点。现状图来自静态走读，尚未做 GPU 抓帧。

## 逐轮对话

[19 可编程范围](#turn-19) · [20 Camera 与 View](#turn-20) · [21 资源与合批](#turn-21) · [22 B1/B2 与排序](#turn-22) · [23 版本化案例](#turn-23) · [24 GPU 操作边界](#turn-24) · [25 统一版本化](#turn-25) · [26 所有权与复用](#turn-26) · [27 建图入口与 ECS](#turn-27)

[9 现状图](#turn-9) · [10 架构评价](#turn-10) · [11 ECS 与图](#turn-11) · [12 跨帧并行](#turn-12) · [13 线程模式](#turn-13) · [17 开工范围复核](#turn-17) · [18 拆分](#turn-18)

接续 [M3 第 6～8 轮](./m3-render-pipeline-conversation.md)。第 11～13 轮的提问和引言在两篇中保留，答复按原章节分列并互链。[第 14～16 轮](./asset-system-extension-conversation.md#turn-14)集中讨论资产驻留与 Handle。保留当时观点与后续修正，省略工具调用及界面通知，交互图改引仓库内的图文版。

<a id="turn-9"></a>

### 第 9 轮　现状流程图、架构图与地板纹理路径

**用户**

现在我们来继续讨论渲染管线重构的内容，我需要你先帮我制作一个当前渲染管线的流程图和架构图，以便我们后续的讨论

**助手进度**

我会先读交接记录，再沿当前代码核对一帧的执行顺序和模块关系，分别画成流程图和架构图。交接记录里的重构设想会和已实现的部分分开。

**助手进度**

我会用 visualize 技能把两张图做成可切换的视图，点击节点就能查看对应的源码位置和职责。也会把地板纹理更新这条路径标出来，方便后续逐段讨论。

**助手进度**

我核对了两个编辑器入口。图里会以这次 M3 讨论涉及的 `kairos_editor_app` 为主，单独标注旧编辑器的 Scene 和预览路径。还有个影响讨论的细节，Game 面板用的是上一次渲染回传的纹理句柄，本帧生成的句柄要等后续 UI 轮询才能用。

**助手进度**

两张图的可编辑版本已写入 `docs/research`，Mermaid 语法和 35 个链接都已检查。沿地板纹理追踪时，我确认了一个关键分支：旧绑定在 `present` 开头就会移除，如果没有绘制批次使用它，新绑定就不会创建。

**助手进度**

我会再检查图上的连线、节点切换和窄屏布局，尤其是跨帧回传那条虚线，避免把它误读成同一帧内两个 Pass 的依赖。

**助手**

已根据当前源码 `ddf23cc2` 整理完成，以 `kairos_editor_app` 为主线，保留现有架构和执行逻辑，不引入重构方案。

下面可以切换三个视图，点击任意节点查看具体职责和源码位置。

[单帧流程、模块架构与地板纹理重载图文版](../research/render-pipeline-current.md)

同时保存了[渲染管线现状文档（Mermaid 可编辑版）](../research/render-pipeline-current.md)，方便后续讨论和对照。

**我建议后续先从架构图入手。** 目前 `RenderPipeline` 同时承担图执行、GPU 资源创建、缓存管理、绘制编码和窗口呈现等职责。这些职责之间的耦合，正是我们讨论重构边界的切入点。

本次仅进行了源码走读和制图，尚未进行 GPU 抓帧验证，未修改引擎代码。

<a id="turn-10"></a>

### 第 10 轮　当前架构的保留项和重构边界

**用户**

那我们先从架构图开始讨论，你觉得当前的渲染管线架构存在哪些问题？哪些部分值得保留，哪些部分需要重构？

**助手进度**

我会对照架构图和源码，重点检查三个边界：图能保证什么执行顺序、资源什么时候可用，以及编辑器如何知道刷新完成。然后按影响和改动成本区分值得保留、优先重构和可以后置的部分。

**助手**

我重新审视了一遍当前的架构，包括之前 GraphicsGraph 的设计初衷、现在的实现以及我们在 Inspector M3 中遇到的资源刷新问题。

我的总体判断是：

**当前渲染管线的分层方向是正确的，但各层的职责边界还没有真正建立起来。值得保留整体设计思想，同时对中间层和执行层进行一次系统性重构。**

即使没有这次 Inspector 的需求，我认为随着引擎继续发展，这次重构也迟早需要进行。

#### 一、当前架构的整体评价

沿用刚才的架构图，我对各模块的评价如下。

| 模块 | 评价 | 建议 |
|---|---|---|
| EngineRunner | 🟢 合理 | 保留，适当收窄职责 |
| ECS World | 🟢 合理 | 保留 |
| Extract | 🟡 方向正确，提取不够完整 | 保留并扩展 |
| SceneView / GameView | 🟡 当前够用，扩展性有限 | 逐步通用化 |
| EditorLayer | 🟡 承担了部分渲染职责 | 调整边界 |
| GraphicsCommand | 🟡 抽象有价值，表达能力有限 | 重新设计接口 |
| GraphicsGraph | 🟠 核心思想正确，实现存在结构性问题 | 保留思想，重构内部 |
| RenderPass | 🟠 缺少独立的准备和执行机制 | 重构 |
| RenderPipeline | 🔴 职责过度集中 | 核心重构对象 |
| GPU 资源管理 | 🔴 缺少独立的生命周期管理 | 独立出来 |
| Pipeline 缓存 | 🔴 缓存正确性存在风险 | 重新设计 |
| AssetEvent | 🟢 事件驱动方向正确 | 保留并补充版本语义 |
| egui 集成 | 🟠 与通用渲染架构耦合较深 | 隔离 |
| wgpu | 🟢 满足目前需求 | 保留 |

下面我逐个分析。

---

#### 二、最核心的问题：RenderPipeline 承担了过多职责

这是我认为当前架构最大的问题。

目前的 [RenderPipeline](../../kairos_graphics/src/render_pipeline.rs#L177) 实际承担了以下工作。

```text
RenderPipeline
│
├── 窗口与设备管理
│   ├── Window
│   ├── Surface
│   ├── Adapter / Device / Queue
│   └── Resize
│
├── 帧管理
│   ├── SurfaceTexture
│   ├── CommandEncoder
│   └── Submit / Present
│
├── GPU 资源管理
│   ├── Texture
│   ├── Sampler
│   ├── BindGroup / Layout
│   ├── Mesh Buffer
│   └── 缓存失效
│
├── Pipeline 管理
│   ├── ShaderModule
│   ├── PipelineLayout
│   ├── RenderPipeline 创建
│   └── PipelineCache
│
├── GraphicsGraph 执行
│   ├── 附件创建
│   ├── 节点遍历
│   └── Pass 调度
│
├── DrawCall 准备与执行
│   ├── 查询 ECS World
│   ├── 解析 Material
│   ├── 检查资产状态
│   ├── 创建实例缓冲
│   └── 编码绘制命令
│
├── egui 集成
│   ├── UI 渲染
│   ├── 纹理注册
│   └── 纹理释放
│
└── 错误处理
    ├── GPU 校验
    ├── 错误材质记录
    └── Fallback 资源
```

这些职责具有完全不同的生命周期。

| 对象 | 合理的生命周期 |
|---|---|
| Device、Queue | 渲染设备生命周期 |
| Surface | 窗口生命周期 |
| Texture、Mesh Buffer | 资产生命周期 |
| GPU Pipeline | Shader、布局及渲染状态的生命周期 |
| Render Target | 视图或渲染任务生命周期 |
| CommandEncoder | 当前帧或提交批次 |
| Instance Buffer | 当前帧的数据需求 |
| RenderPass | 当前渲染任务 |

现在这些对象都集中在同一个结构体中进行管理，导致很多原本可以独立完成的操作必须依赖整条渲染流程。

例如：

- 想提前上传一张纹理，需要进入绘制相关逻辑。
- 想提前编译一条 Pipeline，需要获得绘制所需的上下文。
- 想处理资源刷新，需要等待 `present()`。
- 想在没有 Game 视图的情况下确认 GPU 资源就绪，缺少独立入口。
- 想增加一个新的渲染窗口，需要重新考虑哪些缓存应当共享。

**我建议将 RenderPipeline 降级为渲染流程的协调者，将具体能力拆分到独立模块。**

这是本次重构最值得投入的地方。

---

#### 三、第二个核心问题：资源准备与绘制执行耦合

当前存在一条非常关键的调用链。

```text
RenderPipeline.present()
    ↓
handle_render_pass_node()
    ↓
遍历 DrawInstances
    ↓
从 World 查询 Mesh、Material、Shader、Texture
    ↓
检查资产是否就绪
    ↓
查询缓存
    ↓
缓存未命中时创建 GPU 资源
    ↓
组装 PreparedDrawCall
    ↓
begin_render_pass()
    ↓
draw_indexed()
```

对应 [handle_render_pass_node](../../kairos_graphics/src/render_pipeline.rs#L589)。

这里有一个值得肯定的地方。当前代码已经在函数内部区分了资源准备和实际绘制，并且存在 `PreparedDrawCall`。

说明当初的设计已经意识到了这个问题，只是分离还停留在函数内部。

##### 目前这种设计会带来四个问题

**1. 首次绘制可能产生卡顿**

纹理上传、Mesh Buffer 创建、Shader 编译、Pipeline 创建，都可能集中发生在第一次使用资源的那一帧。具体耗时还需要通过 Profiler 实测。

**2. 无法独立判断资源就绪状态**

没有发生绘制，就可能没有发生 GPU 资源创建。

这直接影响我们之前讨论的 Play 等待机制。

**3. 无法自然地支持资源热更新**

当前采用的是下面的策略。

```text
收到 Modified
    ↓
删除旧缓存
    ↓
等待下一次 Draw
    ↓
创建新资源
    ↓
提交后检查错误
```

而我们已经确定的运行时资产刷新需求是：

```text
旧资源继续使用
    ↓
准备新资源
    ↓
验证新资源及其依赖
    ↓
安全帧边界切换
    ↓
回收旧资源
```

两者在资源生命周期上存在根本差异。

**4. 错误处理发生得太晚**

当前部分 GPU 校验错误在 [Queue.submit 之后](../../kairos_graphics/src/render_pipeline.rs#L557) 才进行处理。

这意味着新资源可能已经被用于当前帧的命令编码和提交，之后才能得知它存在问题。

##### 我的建议

建立明确的三个阶段。

| 阶段 | 职责 |
|---|---|
| Prepare | 准备 GPU 资源、Pipeline、绑定和绘制数据 |
| Execute | 使用已经准备好的资源编码渲染命令 |
| Submit | 提交命令，呈现画面，跟踪资源回收 |

其中 Prepare 应当具备独立执行的能力。

未来即使需要异步上传、多线程准备、资源预热，也有明确的接入位置。

---

#### 四、GraphicsGraph 值不值得保留？

**值得保留，而且我认为它应当成为未来渲染管线的核心之一。**

不过，我会区分 GraphicsGraph 的设计思想与当前具体实现。

##### 4.1 值得保留的设计

目前已经具备了一些非常有价值的基础能力。

- 业务层通过 GraphicsCommand 描述渲染任务。
- 使用图来组织渲染任务之间的依赖。
- 将任务声明和 GPU 执行分离。
- 使用逻辑附件 ID 引用渲染目标。
- 支持多个渲染任务合并。
- 尝试进行 Pass 合并、裁剪和实例化。
- 允许离屏渲染结果被其他系统使用。

这些设计方向我都认同。

特别是之前你提出的目标：

> 让业务代码无需关心底层渲染和管线细节，由 GraphicsGraph 组织和优化资源管理与渲染调度。

我认为这个目标今天仍然成立。

##### 4.2 当前 GraphicsGraph 存在的问题

###### 问题一：资源依赖表达不完整

当前 [GraphicsGraph::build](../../kairos_graphics/src/graphics_graph/graph.rs#L29) 主要通过颜色附件之前的写入记录建立依赖。

这对于目前简单的 Game、Scene 渲染路径基本够用。

但如果未来要实现以下流程：

```text
Shadow Pass
    ↓ 写入 Shadow Map
Forward Pass
    ↓ 读取 Shadow Map，写入 HDR Color
Bloom Pass
    ↓ 读取 HDR Color，写入 Bloom Texture
Tone Mapping
    ↓ 读取 HDR Color 和 Bloom Texture
Final Output
```

当前图缺少通用的资源读写声明能力。

具体包括：

- 纹理采样依赖。
- 深度附件依赖。
- Buffer 读写依赖。
- 跨 GraphicsCommand 的资源依赖。
- 外部导入资源。
- 跨帧历史资源。
- Compute Pass 及其资源依赖。

当前每个 GraphicsCommand 独立构图，最后合并已有的节点和边，也限制了跨命令依赖的表达。

###### 问题二：图编译与图执行的边界不完整

目前 GraphicsGraph 会构建和优化图，但是最终执行顺序仍然由 RenderPipeline 在 `present()` 中通过反向 DFS 和栈计算。

这个算法对于存在共享依赖的复杂 DAG，不能普遍保证正确的拓扑执行顺序。

例如：

```text
        A
       / \
      B   C
       \ /
        D
```

B 和 C 都依赖 A。

当前的反向 DFS 如果按照 `D → B → A → C` 的发现顺序入栈，弹出顺序就可能变成 `C → A → B → D`，导致 C 先于 A 执行。

这是算法层面的风险。当前编辑器的简单图未必触发。

我认为未来 GraphicsGraph 应当明确拥有编译阶段。

```text
GraphicsGraph
    ↓
依赖分析
    ↓
合法性检查
    ↓
确定有效输出
    ↓
裁剪无效任务
    ↓
拓扑排序
    ↓
资源生命周期分析
    ↓
生成 CompiledGraph
```

执行器只需要消费已经确定的执行计划。

###### 问题三：部分优化缺少足够的语义约束

目前已经实现了 Pass 合并、裁剪和 Instancing，但是还存在一些问题。

| 优化 | 当前潜在问题 |
|---|---|
| Pass 合并 | 没有完整检查 VP、绘制语义和最终 Store 行为 |
| 图裁剪 | 将所有出度为零的节点视为终点，难以区分真正的输出和无用分支 |
| Instancing | 按 Mesh 和 Material 全局分组，可能改变透明物体等顺序敏感绘制的顺序 |
| 执行排序 | 依赖反向 DFS 的发现顺序 |
| 资源复用 | 缺少基于资源首次和最后使用位置的生命周期分析 |

我建议保留这些优化目标，重新建立它们成立的条件。

尤其是实例化和绘制排序，我倾向于将其交给专门的绘制准备模块负责。GraphicsGraph 主要负责 Pass 级别的调度和资源依赖。

---

#### 五、Extract 的方向正确，但目前提取不够完整

这一部分我比较认可现有设计。

当前 ECS 中存在：

```text
LocalTransform
LODMesh
MaterialComponent
Camera
    ↓
Extract
    ↓
GameView / SceneView
    ↓
DrawCommand
```

它已经将场景逻辑和渲染数据提取进行了初步分离。

当前的 [DrawCommand](../../kairos_graphics/src/drawer.rs#L38) 也很简洁。

```rust
pub struct DrawCommand {
    pub mesh: Handle<Mesh>,
    pub material: Handle<Material>,
    pub local_to_world: float4x4,
}
```

这部分有几个优点：

- ECS 组件不需要持有 GPU 对象。
- 游戏逻辑无需知道 wgpu。
- Extract 可以独立测试。
- 每个视图可以独立组织绘制数据。
- 资产句柄天然适合表达逻辑资源引用。

##### 问题在于提取之后，执行层仍然依赖 World

```text
ECS World
    │
    ├── Extract
    │      ↓
    │   DrawCommand
    │      ↓
    │   GraphicsGraph
    │      ↓
    └──────────────→ RenderPipeline
                       再次查询 World
```

目前 RenderPipeline 仍然需要从 World 获取实际的 Mesh、Material、Shader 和 Texture。

这使得渲染执行层无法脱离主世界独立运行，也会增加未来引入渲染线程、并行准备和帧数据快照的难度。

我的建议是：

**保留 Extract，同时逐步建立独立的渲染数据边界。**

```text
Main World
    ↓
Extract
    ↓
Render Frame Data
    ↓
Prepare
    ↓
Prepared Frame
    ↓
Execute
```

这里不一定要立刻引入第二套 ECS World。

初期可以使用结构化的帧数据、资产引用和独立的 GPU 资源管理器满足需求。是否需要完整的 Render World，可以在明确并行渲染需求后再决定。

---

#### 六、GPU 资源管理需要成为独立的子系统

目前引擎已经有比较完整的 CPU 资产系统。

```text
AssetServer
Assets<T>
Handle<T>
AssetId<T>
AssetEvent<T>
```

但在 GPU 侧，目前主要依靠 RenderPipeline 中的三个 HashMap。

```rust
pipeline_cache
texture_cache
mesh_buffer_cache
```

这对于简单渲染是可行的，但随着资产管理能力逐步完善，GPU 侧也需要有相对应的资源管理能力。

我倾向于明确划分三个层次。

| 层次 | 负责的资源 |
|---|---|
| Asset System | CPU 侧资产、文件加载、序列化、资产依赖 |
| GPU Resource Management | GPU Texture、Buffer、Sampler、BindGroup 等 |
| GraphicsGraph | 当前渲染任务使用的逻辑资源、临时附件及其依赖 |

这里有一个非常重要的区别。

##### 持久资源与临时资源需要分开管理

**持久资源**

- 从 PNG 加载的纹理。
- Mesh 顶点与索引缓冲。
- 材质绑定资源。
- ShaderModule。
- GPU Pipeline。

**临时资源**

- 当前帧的深度附件。
- 后处理过程中使用的中间纹理。
- 临时计算缓冲。
- 当前帧的实例数据。

此外还有一类**跨帧资源**，例如历史帧纹理、编辑器视图输出、某些需要持续保存的渲染目标。

这三类资源的创建、复用、失效和回收策略不同。

当前代码中，Game 视图的颜色附件和深度附件会在每帧重新创建，VP Buffer、BindGroup 和实例缓冲也在绘制过程中创建。

未来可以通过独立的资源池、帧缓冲分配器及生命周期管理来优化这些开销。

---

#### 七、Pipeline 缓存的设计需要重新考虑

当前的 PipelineKey 很简单。

```rust
struct PipelineKey {
    shader: Option<AssetId<ShaderAsset>>,
    render_state: RenderState,
}
```

但实际创建 Pipeline 时，还需要其他信息。

| 创建参数 | 当前是否包含在 Key 中 |
|---|---|
| Shader ID | ✅ |
| RenderState | ✅ |
| Texture BindGroupLayout | ❌ |
| Color Target Format | ❌ |
| Depth / Stencil Format 与是否存在 | ❌ |
| Vertex Layout | 当前固定 |
| Instance Layout | 当前固定 |
| MSAA Sample Count | 当前固定为 1 |

这意味着相同 Shader 和 RenderState 在某些不兼容的渲染目标或纹理布局下，可能错误地复用同一条 Pipeline。

另外还有几个问题：

- ShaderModule 在新建 Pipeline 时重复创建。
- Pipeline 的错误状态与 Material 的错误状态耦合。
- Material 修改渲染状态后，旧 Pipeline 缺少明确的淘汰策略。
- 缺少独立的 Pipeline 预编译机制。
- 缺少 Pipeline 编译失败后的版本恢复机制。

我的建议是独立出 Pipeline 管理模块，统一负责以下内容。

```text
Pipeline Management
├── ShaderModule Cache
├── BindGroupLayout Cache
├── PipelineLayout Cache
├── RenderPipeline Cache
├── Pipeline Descriptor / Key
├── 编译状态
├── 错误诊断
└── 失效与回收
```

缓存键应该由实际影响兼容性和创建结果的描述信息生成。对于引擎明确保证固定的参数，可以通过类型和接口约束保持固定。

---

#### 八、编辑器与渲染管线的耦合需要减少

这一点我认为也很重要，尤其是 KairosEngine 未来需要支持独立游戏运行。

当前 GraphicsGraph 的节点中直接存在：

```rust
pub enum GraphNode {
    None,
    RenderPass(...),
    OutputToFrameBuffer(...),
    BindAttachmentToEgui(...),
    CopyAttachmentToEGui(...),
}
```

RenderPassNode 中还包含：

```rust
pub egui_draw: Option<EguiDraw>
```

这意味着通用渲染图需要理解：

- egui 的绘制数据。
- egui 的 TextureId。
- egui 的纹理注册和释放。
- 编辑器使用的异步句柄传递机制。

与此同时，EditorLayer 还需要负责创建颜色附件、深度附件，指定格式，配置 Load/Store 行为，并手动构建 Game RenderPass。

我认为这里存在双向耦合。

```text
Editor
    需要了解底层渲染任务的构造细节
        ↕
Graphics
    需要了解编辑器 UI 的实现细节
```

未来我更希望形成这样的关系。

```text
Editor
├── Scene View
├── Game View
├── Asset Preview
└── egui Integration
        ↓
    Render API
        ↓
    Graphics System
```

编辑器可以声明自己需要一个什么样的渲染视图、输出尺寸和输出用途。

渲染系统负责生成对应的渲染任务，egui 集成层负责消费输出结果。

同时依然允许有特殊需求的模块自定义 Pass，保留底层扩展能力。

---

#### 九、我建议保留与重构的最终边界

如果由我来确定本次重构的范围，我会这样划分。

##### 🟢 第一类：明确保留

- wgpu 渲染后端。
- EngineRunner 主循环。
- ECS 的 Extract 阶段。
- CPU 资产系统及其 Handle、AssetId、AssetEvent。
- 基于视图组织绘制数据的思想。
- GraphicsCommand 声明渲染任务的思想。
- GraphicsGraph 组织渲染任务和资源依赖的思想。
- 离屏渲染和实例化能力。
- 现有 Material、Mesh、Texture、Shader 资产体系的基础结构。

##### 🟠 第二类：本次重点重构

- RenderPipeline 的职责拆分。
- GPU 资源管理和生命周期。
- GPU Pipeline 的创建、缓存与失效。
- Prepare 与 Execute 分离。
- GraphicsGraph 的资源依赖和编译机制。
- RenderPass 的声明与执行接口。
- 资产运行时刷新、版本切换和错误恢复。
- 编辑器与通用渲染模块的边界。

##### 🔵 第三类：设计时考虑，暂时不要求实现

- 独立渲染线程。
- 多帧并行。
- 完整 Render World。
- 多窗口、多设备。
- Compute Pass 与异步计算。
- GPU Driven Rendering。
- Bindless。
- 复杂的材质系统和 Shader 变体系统。
- 多图形后端抽象层。

这些能力会影响架构设计，但没有必要全部纳入第一轮实现。

---

#### 十、我目前对重构的总体建议

结合上次讨论的 A、B、C 三个选项，我现在更倾向于 **C 的评估范围，分阶段实施**。

原因是进一步检查源码后，我发现 GraphicsGraph 本身也存在依赖表达、执行顺序、优化正确性和编辑器耦合方面的问题。仅仅拆分 RenderPipeline，仍然会留下不少结构性限制。

不过，在正式开始设计新架构之前，我认为我们应该先确定一个根本问题。

##### 我们希望 GraphicsGraph 在未来的渲染管线中扮演什么角色？

这里有三种不同的定位。

| 方案 | GraphicsGraph 的定位 | 特点 |
|---|---|---|
| A | 渲染命令调度器 | 负责组织 Pass 和执行顺序，资源管理完全外置 |
| B | 完整的 RenderGraph / FrameGraph | 负责 Pass 依赖、资源读写、图编译、临时资源生命周期及执行计划 |
| C | 整个渲染系统的核心管理框架 | 在 B 的基础上，进一步管理持久 GPU 资源、材质、Pipeline 和资产刷新 |

**我个人推荐 B。**

让 GraphicsGraph 专注于回答三个问题：

- 这一帧需要执行哪些渲染任务？
- 这些任务之间存在什么依赖，应当以什么顺序执行？
- 这些任务需要哪些资源，资源在什么时间段内有效？

而资产管理、持久 GPU 资源、Pipeline 管理、场景提取应当拥有各自独立的职责。

这个定位一旦确定，剩下的模块边界就会清晰很多。

**你对 GraphicsGraph 未来的定位，更倾向于 A、B、C 中的哪一种？** 我们可以先把这个核心问题讨论透，再逐层确定整个渲染管线的架构。

<a id="turn-11"></a>

### 第 11 轮　同一 World 的并行能力与 AssetSystem 复用

> 本篇收录第 1、4～6 节。同轮的第 2～3 节和末尾的资产方案比较见[AssetSystem 扩展](./asset-system-extension-conversation.md#turn-11)。

**用户**

1. 为什么Extract要把数据抽取复制到独立的FrameData/World？我们的ECS本身就是支持并行的呀，在同一个World上跑不行吗？为什么不行，有哪些问题？
2. GPU侧可以和CPU侧共用AssetSystem吗？如果不能的话，我觉得ResourceManagement这个概念不太好，太像是面向对象设计中的超级管理类对象了，以及 Pipeline Management 这个概念。我是觉得我们渲染模块要重构的话可以参考现在的ecs和asset模块
3. B

**助手进度**

我会先核对 Kairos 自己的 ECS 并行调度和 `Assets<T>` 存储机制，看哪些能力能直接复用。GraphicsGraph 就按你选的 B 继续讨论。

**助手**

这三个问题实际上可以归到同一个架构设计原则上。

**既然 KairosEngine 已经拥有自己的 ECS 和 AssetSystem，那么渲染模块应该尽可能建立在这两个基础设施之上，充分利用它们已有的数据管理、调度、并行、依赖和生命周期能力。**

我重新看了一遍当前 `kairos_ecs` 和 `kairos_asset` 的实现，我认为之前提出的架构确实有调整空间。

另外，第三点确定下来：

**GraphicsGraph 采用 B，定位为完整的 RenderGraph / FrameGraph，负责渲染任务依赖、图编译、临时资源生命周期和执行计划。**

---

#### 一、为什么需要独立的 FrameData / RenderWorld？

先说我的结论。

**当前 KairosEngine 完全可以在同一个 World 上运行渲染系统。我认为现阶段没有充分的理由引入第二个 World，也没有必要强制复制一份完整的渲染帧数据。**

之前我把渲染数据隔离和独立 World 联系得过于紧密了。这两件事需要分开讨论。

##### 1.1 我们首先要区分三种并行

###### 第一种：同一帧内的 System 并行

这正是我们现在 ECS 已经具备的能力。

```text
Frame N
│
├── Update
│   ├── AnimationSystem       ─┐
│   ├── GameplaySystem        ─┼── 并行
│   └── AudioSystem           ─┘
│
├── PostUpdate
│   └── TransformPropagation
│
├── Extract
│   ├── ExtractMesh           ─┐
│   ├── ExtractLight          ─┼── 并行
│   └── ExtractCamera         ─┘
│
├── Prepare
│   ├── PrepareTexture        ─┐
│   ├── PrepareMesh           ─┼── 并行
│   └── PrepareShader         ─┘
│
└── Render
    └── ExecuteGraph
```

只要数据访问不存在冲突，这些系统就可以由 ECS 并行调度。

我核对了当前的 [MultiThreadedExecutor](../../kairos_ecs/src/schedule/executor/multi_threaded.rs#L186)，它已经会根据 System 的访问权限判断兼容性。

例如：

```rust
fn prepare_mesh(
    meshes: Res<Assets<Mesh>>,
    mut gpu_meshes: ResMut<GpuMeshes>,
)

fn prepare_texture(
    textures: Res<Assets<Texture>>,
    mut gpu_textures: ResMut<GpuTextures>,
)
```

两个 System 操作不同的资源，可以并行执行。

这种情况下，完全不需要第二个 World。

###### 第二种：CPU 与 GPU 并行

```text
时间 ──────────────────────────────→

CPU    [构建帧 N]   [构建帧 N+1]   [构建帧 N+2]

GPU                [执行帧 N]     [执行帧 N+1]
```

CPU 将命令提交给 GPU 后，可以继续执行后续工作。

这种并行同样不要求有两个 World。需要解决的是 GPU 资源的使用寿命、缓冲区覆盖和提交同步等问题。

###### 第三种：游戏逻辑与渲染逻辑跨帧并行

```text
时间 ──────────────────────────────→

Game Thread     [Update N] [Update N+1] [Update N+2]

Render Thread              [Render N]   [Render N+1]

GPU                                     [Execute N]
```

这才是引入独立 RenderWorld 或渲染快照的主要理由之一。

假设：

- 渲染线程正在读取第 N 帧的 Transform。
- 游戏线程正在修改第 N+1 帧的 Transform。

如果两者访问同一份组件数据，就产生了读写冲突。

当前 ECS 可以保证访问安全，但会让发生冲突的系统互相等待。

**ECS 能够解决数据竞争问题，但无法自动让同一份数据同时保存两个时间点的状态。**

如果未来我们希望达到这种跨帧并行，就需要考虑：

- 双缓冲。
- 不可变快照。
- 版本化数据。
- 独立的 RenderWorld。
- 只复制发生变化的渲染数据。

这些都是可选方案。

目前我们的 [Main Schedule](../../kairos_engine/src/schedule.rs#L205) 也是依次执行各阶段，尚未采用这种跨帧流水线。

所以我认为现在没有必要提前承担双 World 的复杂度。

##### 1.2 那么 Extract 还有没有必要存在？

我认为仍然非常有必要。

因为 Extract 还有一个更重要的职责，**将业务数据转换为适合渲染使用的数据。**

例如一个 Entity 可能拥有：

```text
Entity
├── LocalTransform
├── GlobalTransform
├── LODMesh
├── MaterialComponent
├── PhysicsBody
├── Script
├── Animator
├── Visibility
└── EditorMetadata
```

对于渲染而言，真正关心的可能只有：

```text
Renderable
├── WorldMatrix
├── Mesh
├── Material
├── Bounds
└── Visibility
```

进一步还可能需要进行：

- 视锥剔除。
- LOD 选择。
- 渲染层过滤。
- 透明物体排序。
- Instancing 分组。
- GPU 数据格式转换。

这些数据需要计算和组织。

但是计算结果完全可以保存在当前 World 中。

```text
World
│
├── 游戏组件
│   ├── Transform
│   ├── Mesh
│   └── Material
│
├── 渲染派生组件
│   ├── CameraView
│   ├── WorldBounds
│   └── ...
│
├── 渲染资源
│   ├── VisibleEntities
│   ├── DrawLists
│   └── ...
│
└── GPU 相关资源
```

事实上，当前 Camera 和 CameraView 的设计已经是一个不错的例子。

- `Camera` 保存用户设置的相机参数。
- `CameraView` 保存根据视图尺寸等信息计算出来的派生数据。
- 两者存在于同一个 World 中。

这就是我希望继续沿用的设计模式。

甚至当前 Extract 每帧为 SceneView 和 GameView 分别复制 Mesh Handle、Material Handle、变换矩阵的方式，也可以重新评估是否必要。

例如两个视图可以共享一部分实例数据，各自维护可见实例索引。

###### 我的建议

| 设计 | 建议 |
|---|---|
| 单 World | ✅ 采用 |
| ECS 并行调度渲染系统 | ✅ 采用 |
| Extract 阶段 | ✅ 保留 |
| 渲染派生组件与资源 | ✅ 采用 |
| 每帧完整复制场景数据 | ❌ 不要求 |
| 独立 RenderWorld | 暂不引入 |
| 独立渲染线程 | 后续根据性能需求决定 |

---

> [第 2～3 节](./asset-system-extension-conversation.md#turn-11)讨论资产复用与类型化存储。

#### 四、Pipeline 也应该采用同样的设计思路

Pipeline 本身稍微特殊一些。

普通的 GPU Mesh、Texture 通常能够找到明确的来源资产。

而一条 GPU Pipeline 往往由多个输入组合生成。

```text
Shader
RenderState
VertexLayout
BindGroupLayout
ColorFormat
DepthFormat
SampleCount
       │
       ↓
  PipelineDescriptor
       │
       ↓
  wgpu::RenderPipeline
```

因此 Pipeline 不一定适合与 GPU Texture 使用完全相同的身份机制。

但我们仍然可以沿用 ECS 的设计模式。

###### 数据独立存在

```rust
#[derive(Resource)]
struct PipelineCache { ... }

#[derive(Resource)]
struct PipelineLayoutCache { ... }

#[derive(Resource)]
struct BindGroupLayoutCache { ... }

#[derive(Resource)]
struct ShaderModuleCache { ... }
```

###### 行为由 System 负责

```rust
fn collect_pipeline_requests(...)

fn prepare_pipeline_layouts(...)

fn compile_pipelines(...)

fn invalidate_pipelines(...)

fn retire_unused_pipelines(...)
```

###### 扩展能力由 Trait 和注册机制提供

例如未来某种渲染管线可以声明自己的特化参数。

```rust
trait SpecializedPipeline {
    type Key;

    fn specialize(
        &self,
        key: &Self::Key,
    ) -> PipelineDescriptor;
}
```

这些目前只是接口示意，具体类型还需要结合实际的 Material、Shader 和 Pass 设计确定。

核心原则是：

- Resource 保存数据和状态。
- System 执行处理逻辑。
- Trait 描述扩展协议。
- Schedule 组织执行依赖。
- Event / Message 传递变化。
- 类型系统约束合法的组合。

这样整个渲染模块就能与现在的 ECS、Asset 模块保持统一的设计风格。

---

#### 五、结合你刚才的意见，我会将整体架构调整为这样

```text
┌───────────────────────────────────────────────────────┐
│                     Engine World                      │
│                                                       │
│  ┌─────────────────┐    ┌──────────────────────────┐  │
│  │ ECS Components  │    │      Asset System        │  │
│  │                 │    │                          │  │
│  │ Transform       │    │ Assets<Mesh>             │  │
│  │ Camera          │    │ Assets<Texture>          │  │
│  │ LODMesh         │    │ Assets<Material>         │  │
│  │ Material        │    │ Assets<Shader>           │  │
│  └────────┬────────┘    └────────────┬─────────────┘  │
│           │                          │                │
│           ▼                          ▼                │
│  ┌─────────────────┐    ┌──────────────────────────┐  │
│  │ Extract Systems │    │  Render Asset Systems    │  │
│  │                 │    │                          │  │
│  │ CameraView      │    │ PrepareTexture           │  │
│  │ Visibility      │    │ PrepareMesh              │  │
│  │ RenderInstances │    │ PrepareShader            │  │
│  │ DrawLists       │    │ PrepareMaterial          │  │
│  └────────┬────────┘    └────────────┬─────────────┘  │
│           │                          │                │
│           │                          ▼                │
│           │             ┌──────────────────────────┐  │
│           │             │    Render Resources      │  │
│           │             │                          │  │
│           │             │ RenderAssets<GpuMesh>    │  │
│           │             │ RenderAssets<GpuTexture> │  │
│           │             │ RenderAssets<GpuShader>  │  │
│           │             │ PipelineCache            │  │
│           │             │ LayoutCache              │  │
│           │             └────────────┬─────────────┘  │
│           │                          │                │
│           ▼                          │                │
│  ┌──────────────────────────────┐    │                │
│  │        GraphicsGraph         │    │                │
│  │                              │    │                │
│  │  Pass 声明 / 资源读写声明     │    │                │
│  │  依赖分析 / 编译 / 优化       │    │                │
│  │  临时资源生命周期             │    │                │
│  └──────────────┬───────────────┘    │                │
│                 ▼                    │                │
│  ┌──────────────────────────────┐    │                │
│  │      Prepare Draw Systems    │◄───┘                │
│  │  Pipeline 特化 / 排序 / 合批  │                     │
│  └──────────────┬───────────────┘                     │
│                 ▼                                     │
│  ┌──────────────────────────────┐                     │
│  │       Graph Execution        │                     │
│  │       Render / Compute       │                     │
│  └──────────────┬───────────────┘                     │
│                 │                                     │
└─────────────────┼─────────────────────────────────────┘
                  ▼
        ┌───────────────────┐
        │       wgpu        │
        │ Device / Queue    │
        │ Submit / Present  │
        └───────────────────┘
```

这是目前的概念草图，具体系统的执行先后、设备资源的挂载位置和 Pipeline 请求的生成阶段还需要继续设计。

这个架构有几个重要特征：

1. **只有一个 World。**
2. 充分利用 ECS 的 System、Resource、Schedule 和并行调度。
3. GPU 资产尽可能复用现有 AssetSystem 的能力。
4. 避免引入集中式的超级 Manager。
5. GraphicsGraph 负责渲染任务和临时资源的依赖管理。
6. 持久 GPU 资产的更新可以独立于 GraphicsGraph 和窗口绘制推进。
7. 渲染执行阶段使用准备好的数据，减少临时资产解析与创建。

---

#### 六、目前我们已经确定和需要继续讨论的内容

| 议题 | 当前结论 |
|---|---|
| GraphicsGraph 定位 | ✅ 已确定采用 B，完整 FrameGraph |
| ECS 并行能力 | 建议充分复用 |
| World 数量 | 建议保持单 World |
| Extract | 建议保留，负责渲染派生数据 |
| 超级 Manager | 建议避免 |
| GPU 资产存储 | 待确定 |
| Pipeline 存储与特化 | 待详细讨论 |
| Graph 与 ECS 调度的关系 | 待详细讨论 |
| 渲染模块注册与扩展方式 | 待详细讨论 |

> [本轮末尾的三个资产方案](./asset-system-extension-conversation.md#turn-11)是下一轮所说的 B 和 C。

<a id="turn-12"></a>

### 第 12 轮　跨帧并行与通用运行时表示

> 本篇收录第 1 节。同轮的第 2～10 节见[AssetSystem 扩展](./asset-system-extension-conversation.md#turn-12)。

**用户**

1. 我觉得CPU游戏逻辑和渲染的跨帧并行值得考虑
2. B作为备选，深入讨论C

**助手进度**

我会把跨帧并行纳入设计前提，再对照 `kairos_asset` 已有的依赖、加载和处理机制，看看方案 C 能复用什么，哪些职责应留在渲染侧。也会用地板纹理连续两次 Apply 的场景检验这套设计。

**助手**

好的，我们接下来将 **CPU 游戏逻辑与渲染的跨帧并行作为正式的架构设计目标来考虑**，同时深入讨论 C，保留 B 作为备选方案。

我觉得这两个问题应该放在一起讨论，因为它们最终都会涉及一个核心问题：

**当同一份资产在不同的系统、不同的线程、不同的帧中被使用时，如何表达它的身份、版本、派生关系以及生命周期？**

这也是我认为 C 值得深入设计的原因。

---

#### 一、重新考虑跨帧并行与 World 的关系

之前我们讨论了单 World 和双 World。现在既然要考虑跨帧并行，就需要重新评估它们的取舍。

但我暂时依然不会直接选择双 World，因为还有其他可行的架构。

##### 1.1 我们希望实现的运行模式

```text
时间 ──────────────────────────────────────────────────→

Game Thread
    ┌────────────┐┌────────────┐┌────────────┐
    │ Simulation ││ Simulation ││ Simulation │
    │   Frame 1  ││   Frame 2  ││   Frame 3  │
    └────────────┘└────────────┘└────────────┘
             │             │             │
             ▼             ▼             ▼
Render Thread
             ┌────────────┐┌────────────┐┌────────────┐
             │   Render   ││   Render   ││   Render   │
             │   Frame 1  ││   Frame 2  ││   Frame 3  │
             └────────────┘└────────────┘└────────────┘
                      │             │             │
                      ▼             ▼             ▼
GPU
                      ┌────────────┐┌────────────┐
                      │  Execute   ││  Execute   │
                      │  Frame 1   ││  Frame 2   │
                      └────────────┘└────────────┘
```

在某一个时刻，可能同时存在：

- CPU 正在计算 Frame 3 的游戏逻辑。
- CPU 正在准备 Frame 2 的渲染命令。
- GPU 正在执行 Frame 1 的图形命令。

此时，三个阶段对数据的要求是不一样的。

| 数据 | Game Frame 3 | Render Frame 2 | GPU Frame 1 |
|---|---|---|---|
| Transform | 读写最新状态 | 读取上一帧状态 | 使用已上传的数据 |
| Camera | 读写最新状态 | 读取上一帧状态 | 使用已上传的数据 |
| Texture | 可能正在修改 | 使用已发布版本 | 使用提交时的版本 |
| Material | 可能正在修改 | 解析对应版本 | 使用已绑定资源 |
| GPU Pipeline | 通常不关心 | 查询或准备 | 正在使用 |

所以这里真正需要解决的问题，是**不同时间点的数据所有权和可见性**。

##### 1.2 可以考虑三种方案

###### 方案一：单 World + 渲染数据双缓冲

```text
World
├── Gameplay Components
├── Assets<T>
├── Render Components
│
├── RenderFrame A ────── Render Thread 读取
└── RenderFrame B ────── Game Thread 写入
```

Game Thread 将当前帧需要的渲染数据写入 B，同时 Render Thread 使用 A。

完成后交换。

优点：

- 保持单 World。
- 不需要维护两个 ECS 世界的实体映射。
- 数据边界清晰。
- 相对容易控制内存分配。

问题：

- 必须明确哪些数据需要跨帧保存。
- 需要解决缓冲区归还和线程同步。
- 真正交给渲染线程的数据不能继续借用正在被游戏线程修改的 World。
- 渲染线程若需要独立使用 ECS 调度，还需要额外的执行环境。

###### 方案二：Main World + Render World

```text
Main World                         Render World
┌────────────────────┐            ┌──────────────────────┐
│ Gameplay           │            │ Render Components    │
│ Physics            │            │ Render Resources     │
│ Transform          │  Extract   │ GPU Assets           │
│ Assets<T>          │───────────→│ Render Schedule      │
│ Camera             │            │ GraphicsGraph        │
└────────────────────┘            └──────────────────────┘
```

两个 World 各自运行自己的 ECS Schedule。

优点：

- 游戏线程和渲染线程具有独立的数据访问范围。
- 两边都能充分使用现有 ECS 的调度机制。
- 渲染侧可以独立组织 System、Resource、Component。
- 未来扩展复杂渲染功能时比较自然。

问题：

- 需要维护两个世界之间的数据同步。
- 可能需要实体映射。
- 需要额外处理资产生命周期和变更传播。
- 如果 Extract 实现得不好，会产生大量重复复制。
- 调试和性能分析更加复杂。

###### 方案三：单一业务 World + 独立渲染执行环境

这是我目前更感兴趣的一种折中方式。

```text
Main World
├── Gameplay
├── Physics
├── Assets<T>
├── Camera
└── Extract Systems
         │
         │ Frame 数据 + Asset 变更
         ▼
    Frame Exchange
         │
         ▼
Render Execution Context
├── Render Schedule
├── Render Assets
├── GPU Resources
├── GraphicsGraph
└── Render Systems
```

渲染侧仍然可以使用一个 `kairos_ecs::World` 作为执行环境，但这个 World 不要求镜像游戏世界的完整实体结构。

例如渲染侧只持有：

- 渲染相关 Resource。
- 当前帧的渲染输入。
- 持久 GPU 资产。
- 必要的渲染实体。
- 渲染 Schedule。

从技术实现上看，这仍可能是双 World，但它避免了维护两份完整场景结构的要求。

**我目前比较倾向于方案三，同时让渲染模块支持单线程和跨帧并行两种执行模式。**

这样开发初期可以先使用单线程验证架构和正确性，将来不需要推翻数据边界就可以启用跨帧并行。

不过这个问题我们可以稍后再单独深入讨论。接下来重点讨论 C。

---

<a id="turn-13"></a>

### 第 13 轮　线程模式、资产版本和 CPU 像素释放

> 本篇收录第 1 节。同轮的第 2～8 节见[AssetSystem 扩展](./asset-system-extension-conversation.md#turn-13)。

**用户**

1. 方案三看起来不错，但是否有必要保留单线程执行模式，保留的话会不会对最终游戏有冗余设计影响性能、增加代码复杂度不利于review之类的？
2. 我记得现在的AssetId/Handle 好像是有version的？整个Asset模块里肯定有version相关内容，不然现在的加载、替换是怎么做的
3. 我倾向于C-B，GpuTexture应该是同一个Texture在GPU上的一种运行时表示。不过这里有个问题，如果纹理上传到GPU之后，我希望释放CPU侧的纹理数据，此时GpuTexture的生命周期怎么管理？

**助手进度**

我会沿代码追一下 `AssetId`、`Handle`、加载替换和最后一个强引用释放的路径，再用“上传后释放 CPU 像素”这个例子检验 C-B。线程模式也会区分调试需求和正式游戏需要付出的成本。

**助手**

你提的第三个问题非常关键，它让我意识到之前 C-B 的设计中，有一个需要修正的隐含假设：**派生表示的生命周期是否必须依附于 CPU 资产数据的生命周期？**

如果这个关系设计得不好，未来不仅是纹理，Mesh、音频、物理碰撞数据等都会遇到类似的问题。

我们分别讨论。

#### 一、是否有必要保留单线程执行模式？

我的结论是，**如果我们确定跨帧并行是引擎的正式架构目标，我不建议为了兼容而长期维护两套运行模式。**

之前建议保留单线程模式，主要是出于调试便利性、渐进式迁移和降低初期实现难度的考虑。但你提出的维护成本确实值得重视。

##### 1.1 保留单线程模式有什么代价？

假设我们允许用户配置：

```rust
pub enum RenderExecutionMode {
    SingleThreaded,
    Pipelined,
}
```

那么以下问题都需要考虑两种模式。

| 问题 | 单线程 | 跨帧并行 |
|---|---|---|
| Frame 数据传递 | 可以直接访问 | 需要所有权移交 |
| World 数据访问 | 可以直接借用 | 必须满足跨线程边界 |
| GPU 资产更新 | 可以同步处理 | 需要处理异步结果 |
| 资源回收 | 相对简单 | 需要考虑在途帧 |
| 窗口 Resize | 直接处理 | 需要同步或传递请求 |
| 错误传播 | 可以直接返回 | 可能需要跨线程通知 |
| 退出流程 | 顺序释放 | 需要停止调度、等待线程退出 |
| 测试 | 一套执行模式 | 两种模式都需要验证 |

真正麻烦的地方在于，随着代码不断迭代，很容易出现：

```rust
if single_threaded {
    // 特殊处理
} else {
    // 并行处理
}
```

如果这样的分支分散在资源准备、图执行、窗口管理和资产刷新中，就会明显增加 Review 难度。

甚至可能出现只在其中一种执行模式下触发的 Bug。

##### 1.2 是否一定会影响最终游戏性能？

不一定。

如果通过 Cargo Feature 在编译期选择执行模式，可以消除未启用模式的大部分运行时成本。

如果两种模式只在最外层调度器中存在差异，也可以将运行时开销控制得很低。

但是：

**编译期消除代码，并不能消除设计、维护、测试和 Review 的成本。**

这才是我认为更重要的取舍。

##### 1.3 我现在建议采用的方式

只定义一套正式的渲染执行架构。

```text
Main World
    │
    │ Extract
    ▼
Frame Exchange
    │
    ▼
Render Context
    │
    │ Render Schedule
    ▼
GPU
```

所有模块从设计之初就遵守这个数据边界。

即使在开发初期还没有真正启动独立渲染线程，也按照相同的数据所有权和接口组织代码。

单元测试可以直接调用某一个阶段，例如独立执行 Extract、Prepare 和 Graph Compile。测试也可以在同一个线程上顺序驱动两个执行环境，无须提供一套正式游戏可选的单线程运行模式。

这样既能保证可测试性，也能避免长期维护两套生产架构。

###### 还有一点需要注意

跨帧并行可能提高吞吐量，但也可能增加输入到画面显示的延迟。

所以未来应该重点设计：

- 最大允许在途帧数。
- 游戏线程与渲染线程之间的背压。
- 渲染落后时如何处理。
- 编辑器交互与游戏运行的延迟要求。

这些问题比是否提供单线程开关更值得投入。

**我的建议是保留方案三，正式运行架构只设计跨帧并行这一种，不对外提供单线程模式。**

---

> [第 14～16 轮](./asset-system-extension-conversation.md#turn-14)讨论运行时表示与引用。第 16 轮末尾曾建议启动整体重构，下面保留用户对此的追问和修正后的判断。

<a id="turn-17"></a>

### 第 17 轮　重新评估渲染架构的讨论程度

**用户**

我觉得我们后面大部分时间是在讨论Asset相关内容，渲染管线的架构内容讨论的足够吗？

**助手**

我重新回顾了一下我们整个讨论的脉络。**我的判断是，Asset 相关内容已经讨论得比较充分，但渲染管线本身的架构讨论还不够。**

上一条回复中，我对整个重构的开工条件判断得有些乐观了。我们已经明确了不少基础设施的设计方向，但距离确定完整的渲染架构还有一段距离。

#### 一、目前各部分的讨论充分程度

| 模块 | 讨论程度 | 当前状态 |
|---|---|---|
| AssetView | 🟢 充分 | 已确定核心设计方向 |
| Handle 与资产身份 | 🟢 充分 | 已确定共享底层抽象 |
| 驻留与生命周期 | 🟢 充分 | 已确定分层策略 |
| 资产版本与热更新 | 🟡 较充分 | 缺少具体发布协议 |
| ECS 与渲染模块的关系 | 🟡 较充分 | 已明确设计原则 |
| 跨帧并行 | 🟡 初步讨论 | 缺少具体线程与同步模型 |
| Extract | 🟡 初步讨论 | 缺少数据组织方案 |
| GraphicsGraph | 🟠 仅确定定位 | 缺少具体架构 |
| RenderPass | 🔴 基本未讨论 | 缺少抽象设计 |
| GraphicsCommand | 🔴 基本未讨论 | 缺少接口设计 |
| RenderPipeline | 🔴 基本未讨论 | 只分析了现有问题 |
| Material 与 Shader | 🔴 基本未讨论 | 缺少整体设计 |
| Pipeline 特化与缓存 | 🟠 初步讨论 | 只明确了部分问题 |
| 绘制队列、排序与合批 | 🔴 基本未讨论 | 缺少设计 |
| Camera 与多视图 | 🔴 基本未讨论 | 缺少设计 |
| 渲染扩展机制 | 🔴 尚未讨论 | 缺少设计 |
| GPU Backend 抽象 | 🔴 尚未讨论 | 尚未确定是否需要 |

我们后半段实际上已经从渲染管线重构，深入到了 AssetSystem 的基础设施重构。

这个方向是有价值的，但我们还需要回到渲染管线本身。

---

#### 二、我认为还有七个重要的架构问题

##### 1. RenderPipeline 究竟是什么？

这是我认为最应该首先讨论的问题。

假设未来 KairosEngine 需要支持：

- Forward Rendering
- Deferred Rendering
- Forward+
- 移动端简化渲染
- 编辑器 Scene 渲染
- 材质预览渲染
- 自定义渲染管线

那么这些渲染方式应该如何定义和组织？

例如：

```text
RenderPipeline
├── ShadowPass
├── DepthPrePass
├── OpaquePass
├── SkyboxPass
├── TransparentPass
├── PostProcessPass
└── FinalPass
```

谁负责定义这些 Pass？

谁决定它们是否启用？

谁决定某台 Camera 使用哪条渲染管线？

用户能否实现自己的 RenderPipeline？

RenderPipeline 是 Trait、Asset、ECS System 集合，还是一个运行时对象？

这些问题我们目前都没有真正讨论过。

##### 2. GraphicsGraph 与 RenderPipeline 的关系

我们目前只确定了 GraphicsGraph 采用完整 FrameGraph 的定位。

但仍然需要明确两者的关系。

例如：

```text
RenderPipeline
    ↓ 声明渲染任务
GraphicsGraph
    ↓ 编译
CompiledGraph
    ↓ 执行
GPU
```

还是：

```text
ECS Render Systems
    ↓ 分别注册任务
GraphicsGraph
    ↓ 编译与调度
Graph Executor
```

甚至是否还需要保留一个叫 `RenderPipeline` 的中心对象，本身都值得讨论。

另外还有：

- GraphicsGraph 每帧重新构建还是缓存编译结果？
- 每个 Camera 独立建图还是整帧统一建图？
- 如何表达跨视图的资源依赖？
- 如何声明外部资源和历史帧资源？
- 如何进行资源复用和关联的生命周期分析？
- 如何表达 Compute、Copy、Render 等不同任务？

这些都是 FrameGraph 的核心架构。

##### 3. RenderPass 的抽象与扩展机制

假设未来开发者想增加一个 SSAO 功能。

理想情况下，他需要做什么？

```rust
struct SsaoPass;
```

然后实现某个 Trait？

还是注册一个 ECS System？

```rust
schedule.add_systems(ssao_system);
```

还是通过声明式的图构建接口？

```rust
graph.add_pass("SSAO", |builder| {
    // 声明输入和输出资源
});
```

这里涉及几个重要问题：

- Pass 的声明与执行如何分离？
- Pass 如何获取渲染数据？
- Pass 能否直接访问 wgpu？
- Pass 能否访问 ECS World？
- 如何表达输入和输出资源？
- 如何实现自定义渲染功能？
- 如何避免每增加一个 Pass 都需要修改 GraphNode 枚举？

我认为这部分会直接决定未来 KairosEngine 渲染模块的扩展体验。

##### 4. ECS Render Schedule 与 GraphicsGraph 如何分工？

我们现在已经拥有两套能够表达依赖关系的基础设施。

```text
ECS Schedule
    ├── System
    ├── 数据访问冲突
    ├── 执行顺序
    └── 并行调度

GraphicsGraph
    ├── Pass
    ├── 资源读写依赖
    ├── 执行顺序
    └── 资源生命周期
```

这里存在一定的职责重叠。

需要明确：

- 哪些工作由 ECS 调度？
- 哪些工作由 GraphicsGraph 调度？
- RenderPass 本身是不是一个 ECS System？
- ECS Schedule 与 GraphicsGraph 是否可以共享部分底层图算法？
- CPU 并行准备和 GPU 任务依赖如何衔接？

如果这部分设计不好，很容易出现两套调度系统相互依赖，却都无法完整掌握执行顺序的问题。

##### 5. Material、Shader 和 GPU Pipeline 的关系

当前我们主要讨论的是 Pipeline 缓存键的问题。

但缓存键只是整个设计的一个结果。

真正的架构问题还包括：

```text
Shader
    ↓
Shader Variant
    ↓
Material
    ↓
Material Instance
    ↓
Pipeline Specialization
    ↓
GPU RenderPipeline
```

例如：

- Shader 如何声明参数和绑定布局？
- Material 如何定义可编辑属性？
- Material 是否支持多个 Pass？
- Material 是否需要 Instance？
- Shader Variant 如何生成？
- Pipeline 如何根据 Mesh、Material、Pass、RenderTarget 进行特化？
- 全局参数、视图参数、材质参数、实例参数如何分组？
- BindGroupLayout 由谁定义？

假设一个材质同时参与颜色绘制、深度预处理和阴影绘制，就可能需要三条不同的 GPU Pipeline。

这会直接影响 Material 和 RenderPass 的接口设计。

##### 6. 从场景到 DrawCall 的完整数据路径

我们目前讨论了 Extract，但还没有设计 Extract 之后的完整数据组织。

未来可能存在这样一条路径：

```text
ECS Entity
    ↓
Extract
    ↓
Render Instance
    ↓
Visibility / Culling
    ↓
LOD Selection
    ↓
Render Queue
    ↓
Sorting
    ↓
Batching / Instancing
    ↓
Prepare Draw
    ↓
DrawCall
```

需要明确：

- 哪些数据是场景级的？
- 哪些数据是视图级的？
- 哪些数据是 Pass 级的？
- 剔除和 LOD 在哪个阶段完成？
- 透明物体如何排序？
- Instancing 能否跨 Entity、SubMesh、Material 执行？
- 将来如何支持 GPU Driven Rendering？

当前 GraphicsGraph 内部直接执行合批，我认为这个职责很可能需要重新划分。

##### 7. 跨帧并行的实际执行模型

虽然我们初步倾向于方案三，但还没有解决具体的运行问题。

```text
Main Thread
    ├── Window
    ├── Editor UI
    ├── Game Simulation
    └── Extract
            │
            ▼
       Frame Exchange
            │
            ▼
Render Thread
    ├── Prepare Assets
    ├── Prepare Draw
    ├── Compile Graph
    ├── Encode
    └── Submit
```

例如：

- Window 和 Surface 分别由谁持有？
- egui 在哪个线程构建和绘制？
- Render Context 是否使用独立的 ECS World？
- 如何传递资产变更？
- Frame Exchange 使用双缓冲还是三缓冲？
- 游戏线程快于渲染线程时如何处理？
- 如何控制输入延迟？
- 窗口 Resize、最小化、设备丢失和退出如何同步？
- 编辑器如何获取上一帧的渲染结果？

这些问题需要在正式实施跨帧并行之前形成一致的方案。

---

#### 三、我们甚至还没有完全确定渲染模块的设计目标

我认为这一点也应该补充。

例如，我们未来希望 KairosEngine 的渲染系统具备什么样的可编程性？

| 能力 | 是否需要支持 |
|---|---|
| 用户自定义 RenderPipeline | 待讨论 |
| 用户自定义 RenderPass | 待讨论 |
| 用户自定义后处理 | 待讨论 |
| 不同 Camera 使用不同渲染管线 | 待讨论 |
| 运行时切换渲染管线 | 待讨论 |
| 渲染管线资产化 | 待讨论 |
| 可视化 RenderGraph 编辑器 | 待讨论 |
| 多种材质和光照模型 | 待讨论 |
| Compute Shader | 待讨论 |
| 多图形后端 | 待讨论 |

这些需求不一定需要在第一轮实现，但它们会影响今天的架构选择。

---

#### 四、我建议调整接下来的工作安排

将目前的重构拆成两个相对独立的设计议题。

##### 议题 A：AssetSystem 扩展

**已经可以进入详细设计与分阶段实施。**

包括：

- Asset 与 AssetView 的底层通用抽象。
- 统一 Handle 体验。
- 版本与异步请求身份。
- 独立驻留。
- 分层驻留策略。
- 资产表示的更新和回收。

##### 议题 B：渲染管线重构

**继续进行架构设计讨论。**

建议按照以下顺序展开：

| 顺序 | 讨论主题 |
|---|---|
| 1 | 渲染系统的设计目标、可编程性与整体架构 |
| 2 | RenderPipeline、GraphicsGraph、RenderPass 的关系 |
| 3 | GraphicsGraph 的资源模型、编译与执行 |
| 4 | ECS Render Schedule 与 Graph 调度边界 |
| 5 | Camera、View、Extract、RenderQueue 与合批 |
| 6 | Shader、Material、Pipeline 与资源绑定体系 |
| 7 | 跨帧并行、线程模型和帧数据交换 |
| 8 | 编辑器集成、扩展机制、迁移与实施计划 |

其中 AssetSystem 的方向也应该继续接受渲染架构的验证，避免过早固化不合适的接口。

---

#### 五、我的最终建议

**暂时不要直接开工整个渲染管线重构。**

我们已经解决了相当一部分底层资源管理问题，但还没有回答一个渲染引擎最核心的架构问题：

> 未来 KairosEngine 的使用者，应该通过什么方式定义、组织和扩展一条完整的渲染管线？

我甚至建议下一轮讨论先暂时放下 Texture、AssetView、Handle、缓存和资源释放这些实现细节。

从一个更高层次的需求开始：

**你希望未来 KairosEngine 的渲染管线具备多大程度的可编程性？**

例如，是引擎提供几条固定的内置渲染管线，允许用户扩展其中的 Pass；还是希望用户能够像编写游戏逻辑一样，完全自主地定义一条渲染管线？

这个选择将直接决定我们后续的整体架构。

<a id="turn-18"></a>

### 第 18 轮　拆分两个专题

**用户**

那就拆成2个文档，一个是AssetSystem扩展，一个是渲染管线重构

## 第 19～27 轮　可编程管线与 GraphicsGraph

保留本次九轮用户提问和助手正文，省略界面元数据、进度通知和工具输出。调整标题层级及仓库内链接。后续轮次修正过的观点仍保留在原处，示例均为讨论稿。

<a id="turn-19"></a>

### 第 19 轮　可编程范围与 SSAO 用例

**用户**

我们来继续讨论渲染管线重构

**助手**

我们接着上次的第 17 轮讨论，先解决**渲染系统的可编程性，以及 RenderPipeline 在整个架构中的定位**。

我重新对照了当前源码。相比上次讨论时的 `ddf23cc2`，现在已经推进到了 `b37a1c61`，AssetSystem 扩展已经落地，渲染侧也开始使用 `AssetViews<GpuTexture>`。这给我们接下来的设计提供了更好的基础。

##### 一、先回顾已经确定的方向

| 议题 | 当前共识 |
|---|---|
| GraphicsGraph | 完整的 FrameGraph，负责任务依赖、资源生命周期、图编译与执行计划 |
| ECS | 复用 System、Resource、Schedule 的设计，避免集中式 Manager |
| AssetSystem | CPU 与 GPU 表示共享资产身份，支持独立驻留 |
| 跨帧并行 | 纳入架构目标，倾向于主 World + 独立渲染执行环境 |
| 实施范围 | 继续讨论架构，暂缓整体实施 |

这些方向我认为依然成立。

##### 二、KairosEngine 应该提供多大程度的渲染可编程性？

我想把这个问题拆成三个层次。

###### A. 固定渲染管线，允许配置

引擎负责定义完整的渲染流程，开发者通过配置启用功能。

```rust
ForwardPipeline {
    shadows: true,
    ssao: true,
    bloom: true,
    msaa: Msaa::X4,
}
```

开发者使用简单，但新增渲染能力通常需要修改引擎源码。

###### B. 内置渲染管线，允许用户扩展

引擎提供 Forward、Deferred 等管线，同时允许开发者注册自己的渲染功能。

```rust
app.add_plugins((
    ForwardPipelinePlugin,
    SsaoPlugin,
    BloomPlugin,
    CustomOutlinePlugin,
));
```

开发者可以编写自己的 Pass，声明输入输出资源，以及参与渲染的阶段。

这种方式已经能够满足大量游戏开发需求，但管线的整体结构仍由引擎决定。

###### C. 完全可编程的渲染管线

引擎提供构建渲染管线所需的基础设施，开发者能够自主组织整个渲染过程。

例如，下面是一个概念性的伪代码。

```rust
fn build_forward_pipeline(
    graph: &mut GraphicsGraph,
    view: &RenderView,
    scene: &RenderScene,
) {
    let shadow = shadow_pass(graph, scene);

    let depth = depth_prepass(graph, view, scene);

    let ao = ssao_pass(graph, view, depth);

    let color = forward_opaque_pass(
        graph, view, scene, depth, shadow, ao,
    );

    let color = skybox_pass(graph, view, color, depth);
    let color = transparent_pass(graph, view, scene, color, depth);
    let color = bloom_pass(graph, color);
    let color = tonemapping_pass(graph, color);

    graph.output(view.target, color);
}
```

用户甚至可以自己实现一条非常简单的卡通渲染管线。

```rust
fn build_toon_pipeline(
    graph: &mut GraphicsGraph,
    view: &RenderView,
    scene: &RenderScene,
) {
    let (color, depth, normals) =
        toon_pass(graph, view, scene);

    let color = outline_pass(graph, color, depth, normals);

    graph.output(view.target, color);
}
```

两条管线共享底层的资源管理、资产准备、图编译、GPU 执行等能力。

##### 三、我的建议是以 C 为基础，同时提供 A 和 B 的使用体验

这三个层次其实可以共存。

```text
           游戏开发者 / 引擎使用者
                      │
       ┌──────────────┼──────────────┐
       ▼              ▼              ▼
    配置内置管线    扩展内置管线    自定义完整管线
       │              │              │
       └──────────────┴──────────────┘
                      │
              Render Pipeline
                 管线组织
                      │
     ┌────────────────┼────────────────┐
     ▼                ▼                ▼
  Render Pass     Compute Pass     Copy Pass
     └────────────────┼────────────────┘
                      ▼
                GraphicsGraph
              依赖分析与图编译
                      │
                      ▼
                Graph Executor
                      │
                      ▼
                     wgpu
```

这个方案有一个我非常看重的设计原则：

**引擎内置的渲染管线，也应该能够完全通过提供给用户的公开接口实现。**

假如引擎自身的 Forward Pipeline 需要访问大量私有接口，用户只能通过有限的回调扩展它，那么这个可编程架构实际上还不够完整。

这也和 KairosEngine 现有 ECS、AssetSystem 的设计理念比较契合。

##### 四、用添加 SSAO 来检验这个架构

假设我是一个游戏开发者，希望给内置 Forward Pipeline 添加 SSAO。

我理想中的开发体验是只需要完成以下工作。

1. 编写 SSAO Shader。
2. 定义 SSAO 参数。
3. 声明需要读取的深度、法线等资源。
4. 声明输出的 AO 纹理。
5. 将 AO 结果接入光照计算。

整个过程中，开发者无需修改：

- `GraphicsGraph` 的内部实现。
- `GraphNode` 枚举。
- 图编译器与执行器。
- 引擎主循环。
- 编辑器 Game、Scene 面板。
- GPU 临时纹理分配与回收逻辑。

不过，这里马上会遇到一个很有价值的架构问题。

**如果内置 Forward Pipeline 原本没有生成法线纹理，SSAO 又需要法线，应该怎么办？**

有三种可能的设计。

| 方案 | 行为 |
|---|---|
| 显式组织 | 管线作者主动增加 DepthNormal PrePass |
| 需求驱动 | SSAO 声明需要 Normal，管线根据需求组织对应 Pass |
| 自动推导 | 引擎根据资源需求寻找生产者，自动构建完整依赖图 |

我目前倾向于第二种，同时允许自定义管线使用第一种。第三种值得深入讨论，它会显著影响 GraphicsGraph 的复杂度和职责范围。

##### 五、我想先和你对齐几个设计目标

这几个问题会直接决定后面架构的形状。

**1. 渲染可编程性**

你是否认同以 C 为基础，同时提供 A 和 B 的使用体验？也就是允许用户完全自主编写渲染管线，引擎内置管线与用户管线具有同等能力。

**2. 渲染管线的选择粒度**

你希望支持到什么程度？

- A. 整个游戏使用一条渲染管线。
- B. 每个 Camera 可以选择不同的渲染管线。
- C. 每个 View 可以选择不同的渲染管线，同一个 Camera 也可以通过不同管线输出多份结果。

我倾向于 C，尤其考虑到我们有编辑器、材质预览、Scene、Game 等需求。

**3. 渲染管线是否需要资产化？**

例如未来项目里存在这样的资产。

```text
Assets/
└── Rendering/
    ├── HighQuality.pipeline
    ├── Mobile.pipeline
    └── Toon.pipeline
```

可以在 Inspector 中编辑管线参数、配置渲染功能、选择 Shader，并允许运行时切换。

**4. 渲染管线的编程方式**

这是我认为最值得深入讨论的一点。

你更希望开发者通过哪种方式组织管线？

- **A. 显式编程。** 像上面的 `build_forward_pipeline`，直接用 Rust 代码组织 Pass 和资源传递。
- **B. ECS 式组合。** 通过 Plugin、System、Resource 注册渲染功能，声明依赖，由引擎组织执行。
- **C. 两者结合。** ECS 负责渲染功能的注册、数据准备和扩展，管线作者显式控制渲染任务的组织，GraphicsGraph 负责依赖分析和编译。

我目前最倾向于 **C**，但这也会引出下一轮讨论的核心问题——ECS Schedule、RenderPipeline 和 GraphicsGraph 三者究竟如何分工，才能避免重复设计。

<a id="turn-20"></a>

### 第 20 轮　一条游戏管线、多相机与编辑器 View

**用户**

1. 我觉得是这样：我们的引擎会有一些内置渲染管线(Forward、Forward+、Deferred...) 但这些也是在一个抽象层上做的(现在是GraphicsCommand)，不直接通过底层wgpu接口实现，用户要自定义渲染管线的话也可以通过这个抽象层自己构造，同时我们是一个开源引擎，所以如果这个抽象层能力不够的话，用户也可以自己扩展这个抽象层
2. 通常来讲游戏只需要一个渲染管线，从我的游戏开发经验来讲每个Camera都搞一个渲染管线通常不必要，或者说渲染管线本身应该能够支持控制每个相机的渲染，而不是每个相机配一个渲染管线。而对于编辑器下的View，我们可以给它们单独的渲染流程，或者每个View通过GraphicsCommand组织自己的渲染流程，交由同一个渲染管线来执行
3. 我觉得现在不需要考虑和做资产化，但可以保留未来的扩展空间
4. C

**助手**

我理解你的意思了。按照这个思路，我觉得我们可以进一步明确渲染架构的分层了。尤其是你对 Camera 和 View 的看法，让我重新考虑了之前 RenderPipeline 的定位。

我之前倾向于每个 View 可以选择独立的 Pipeline，实际上有些过度设计了。**一条渲染管线本身就应该具备组织多个 Camera、多个渲染目标以及不同渲染流程的能力。**

而且从当前 KairosEngine 的实现来看，我们已经具备了这个方向的雏形。

##### 一、重新定义渲染架构的层次

我建议将整个渲染模块划分为以下几个层次。

```text
┌────────────────────────────────────────────────────────────┐
│                       Application                          │
│                                                            │
│     Game Logic       Editor       Custom Render Feature    │
└────────────────────────────┬───────────────────────────────┘
                             │
┌────────────────────────────▼───────────────────────────────┐
│                    ECS Render Systems                      │
│                                                            │
│       Extract    Visibility    Prepare    RenderQueue      │
└────────────────────────────┬───────────────────────────────┘
                             │
┌────────────────────────────▼───────────────────────────────┐
│                     Render Pipeline                        │
│                                                            │
│    Forward    Forward+    Deferred    Custom Pipeline      │
│                                                            │
│    Shadow    Opaque    Transparent    PostProcess    ...    │
└────────────────────────────┬───────────────────────────────┘
                             │
┌────────────────────────────▼───────────────────────────────┐
│                     GraphicsCommand                        │
│                                                            │
│    Resource    RenderPass    ComputePass    Copy    Draw    │
└────────────────────────────┬───────────────────────────────┘
                             │
┌────────────────────────────▼───────────────────────────────┐
│                      GraphicsGraph                         │
│                                                            │
│   Dependency    Validation    Compilation    Optimization   │
└────────────────────────────┬───────────────────────────────┘
                             │
┌────────────────────────────▼───────────────────────────────┐
│                    Graphics Execution                      │
│                                                            │
│    GPU Resources    Pipeline Cache    Encode    Submit      │
└────────────────────────────┬───────────────────────────────┘
                             │
                      ┌──────▼──────┐
                      │    wgpu     │
                      └─────────────┘
```

这里先表达逻辑职责，暂时不代表具体的 Rust 类型、crate 划分或者线程划分。

按照这个架构，我们需要明确三个核心概念。

| 概念 | 职责 |
|---|---|
| RenderPipeline | 决定这一帧如何渲染 |
| GraphicsCommand | 提供描述渲染任务的公共抽象 |
| GraphicsGraph | 分析这些任务的依赖，生成可执行的计划 |

我认为这三个概念应该保留，而且都值得独立存在。

---

##### 二、RenderPipeline 的定位需要发生变化

当前的 [RenderPipeline](../../kairos_graphics/src/render_pipeline.rs#L177) 实际上承担了大量底层职责。

```text
RenderPipeline
├── Window
├── Device
├── Surface
├── Queue
├── CommandEncoder
├── EguiRenderer
├── PipelineCache
├── MeshBufferCache
├── TextureViews
├── MaterialError
├── Resize
├── GraphExecution
└── Present
```

但按照我们现在讨论的方向，未来真正的 RenderPipeline 应该更接近下面这样。

```rust
pub struct ForwardPipeline {
    pub shadow: ShadowSettings,
    pub lighting: LightingSettings,
    pub post_process: PostProcessSettings,
}
```

其核心行为可能类似于：

```rust
impl RenderPipeline for ForwardPipeline {
    fn render(
        &self,
        context: &RenderContext,
        command: &mut GraphicsCommand,
    ) {
        let shadows = self.render_shadows(context, command);

        for camera in context.cameras() {
            self.render_camera(
                context,
                command,
                camera,
                &shadows,
            );
        }
    }
}
```

以上只是接口示意，Trait 和 Context 的具体设计还需要讨论。

这里有几个重要变化。

###### 1. RenderPipeline 可以看到整帧的渲染需求

它可以自己决定：

- 哪些 Camera 需要渲染。
- Camera 的渲染顺序。
- 哪些 Camera 可以共享阴影贴图。
- 哪些 Camera 需要后处理。
- 哪些 Camera 只需要简化的渲染流程。
- 如何处理多个 Camera 对同一个 RenderTarget 的叠加渲染。
- 哪些资源可以被多个渲染任务复用。

举个例子，一个游戏可能有以下相机。

| Camera | 渲染需求 |
|---|---|
| MainCamera | 完整光照、阴影、后处理 |
| MiniMapCamera | 简化材质、无阴影、无后处理 |
| WeaponCamera | 独立 FOV，叠加到主相机结果 |
| UICamera | UI 绘制 |
| ReflectionCamera | 离屏反射纹理 |

这些完全可以由同一条 ForwardPipeline 组织。

甚至同一条 DeferredPipeline 也可以决定，主相机使用 Deferred，某些辅助相机走简化的 Forward 路径。

这意味着 **RenderPipeline 是一种整体渲染策略，它可以组合多种具体的渲染算法。**

###### 2. RenderPipeline 不应该直接持有底层 GPU 执行环境

ForwardPipeline 不应该关心：

- SurfaceTexture 的获取。
- CommandEncoder 的创建。
- GPU 提交。
- 临时纹理如何分配。
- GPU Pipeline 如何缓存。
- GPU 资源何时可以安全释放。

这些工作应该由 GraphicsCommand 以下的层次处理。

这样即使未来用户自己实现一条完整的管线，也不需要重新实现这些基础设施。

---

##### 三、编辑器 View 应该如何参与渲染？

这里我比较认同你提出的第二种方式，即允许每个 View 通过 GraphicsCommand 组织自己的渲染流程。

实际上当前项目里已经有类似的实现。

例如：

- [GameViewHost](../../kairos_editor_app/src/game_view.rs#L78)
- [SceneWindow](../../kairos_editor/src/ui/scene_window.rs#L363)
- [Mesh Inspector](../../kairos_editor/src/ui/inspector/mesh.rs#L481)
- [Material Inspector](../../kairos_editor/src/ui/inspector/material.rs#L1280)

它们都在构造自己的 GraphicsCommand。

我建议保留这种能力，同时对不同 View 的需求做一些区分。

```text
                         Editor
                            │
       ┌────────────┬───────┴───────┬────────────┐
       ▼            ▼               ▼            ▼
    Game View    Scene View      Preview        egui
       │            │               │            │
       ▼            ▼               │            │
    游戏管线     复用游戏管线          │            │
                  + Gizmo           │            │
                  + Outline         │            │
       │            │               │            │
       ▼            ▼               ▼            ▼
    Command      Command         Command      Command
       │            │               │            │
       └────────────┴───────┬───────┴────────────┘
                            ▼
                      GraphicsGraph
                            │
                            ▼
                         Execute
```

###### Game View

应该完整复用游戏运行时使用的渲染管线。

编辑器只负责提供渲染目标、尺寸以及接收最终渲染结果。

这样才能保证 Game 面板和最终构建运行时的渲染行为一致。

###### Scene View

可以复用游戏管线的部分或全部能力，并追加编辑器专属绘制。

例如：

```rust
let output = pipeline.render_view(
    context,
    command,
    scene_view,
);

draw_grid(command, &output);
draw_gizmos(command, &output);
draw_selection_outline(command, &output);
```

未来也可以支持 Wireframe、Normal、Depth 等调试模式。

###### Material / Mesh Preview

这些场景通常只需要构造非常简单的渲染任务，可以直接使用 GraphicsCommand 和可复用的 Pass。

没必要为了一个材质球预览，启动整套游戏渲染流程。

###### egui

同样可以作为一个独立的 GraphicsCommand 提交，最终消费其他 View 的输出。

这里有一个当前实现需要改进的地方。

目前 [GraphicsGraph::build](../../kairos_graphics/src/graphics_graph/graph.rs#L29) 对每个 GraphicsCommand 分别建图，再将它们合并到一起。不同 Command 之间的资源依赖没有得到完整表达。

例如未来我们希望图能够直接理解：

```text
Game View ──────────► Game Color ──────┐
                                       │
Scene View ─────────► Scene Color ─────┤
                                       ├──► egui ──► Present
Material Preview ───► Preview Color ───┤
                                       │
Mesh Preview ───────► Preview Color ───┘
```

这意味着 GraphicsCommand 可以独立录制，但需要具备跨 Command 引用资源和声明依赖的能力。

这个设计也有利于将来并行录制 GraphicsCommand。

---

##### 四、GraphicsCommand 可能才是此次重构最重要的公共接口

结合你的第一点，我现在认为，我们需要把更多设计精力放在 GraphicsCommand 上。

当前的 [GraphicsCommand](../../kairos_graphics/src/graphics_graph/graphics_command.rs#L24) 已经提供了一些基础能力：

```rust
create_color_attachment()
create_depth_attachment()

set_view_projection_matrix()

begin_render_pass()
draw()
draw_egui()
end_render_pass()

bind_attachment_to_egui()
output_to_framebuffer()
```

但是当前的抽象层次还不够统一。

例如：

- `draw()` 知道 Mesh、Material、Transform。
- `set_view_projection_matrix()` 知道相机矩阵。
- `draw_egui()` 知道具体的 UI 框架。
- `bind_attachment_to_egui()` 知道编辑器的纹理交互方式。
- `begin_render_pass()` 又偏向底层图形接口。

它混合了多个抽象层次。

假设我们未来要支持 Forward+、Deferred、SSAO、Bloom、GPU Skinning、GPU Culling 等功能，就需要认真决定 GraphicsCommand 究竟应该抽象到什么程度。

我认为有三种设计方向值得讨论。

###### 方案 A：偏底层图形指令抽象

类似于对底层图形 API 的进一步封装。

```rust
let mut pass = command.begin_render_pass(desc);

pass.set_pipeline(pipeline);
pass.set_bind_group(0, globals);
pass.set_bind_group(1, material);
pass.set_vertex_buffer(0, vertices);
pass.set_index_buffer(indices);
pass.draw_indexed(0..index_count, 0..instance_count);

pass.end();
```

优点：

- 表达能力强。
- 对特殊渲染算法限制较少。
- 可以支持各种自定义绘制。

缺点：

- 使用者需要了解大量 GPU 相关概念。
- 容易让 GraphicsCommand 逐渐演变成另一套 wgpu 抽象。
- 不便于从高层渲染语义进行优化。

###### 方案 B：偏高层渲染任务抽象

延续当前 GraphicsCommand 的思路。

```rust
let mut pass = command.begin_render_pass(desc);

pass.draw_mesh(mesh, material, transform);
pass.draw_renderers(&opaque_queue);
pass.draw_skybox(skybox);
pass.draw_fullscreen(material);

pass.end();
```

优点：

- 接口简单。
- 使用者无需关心大部分 GPU 细节。
- 引擎可以掌握更多绘制语义。

缺点：

- 新增特殊绘制能力可能需要频繁扩展引擎。
- 很难提前覆盖用户可能需要的所有渲染算法。
- 容易让底层执行器积累大量业务逻辑。

###### 方案 C：分层抽象，两种能力同时提供

这是我目前最倾向的设计。

```text
RenderPipeline
      │
      ▼
┌─────────────────────────────────────────┐
│         High-Level Rendering            │
│                                         │
│   draw_mesh()        draw_renderers()   │
│   draw_skybox()      draw_fullscreen()  │
│   blit()             draw_procedural()  │
└────────────────────┬────────────────────┘
                     │
                     ▼
┌─────────────────────────────────────────┐
│           GraphicsCommand               │
│                                         │
│   RenderPass         ComputePass        │
│   CopyPass           Resource Access    │
│   Draw               Dispatch           │
│   Buffer             Texture            │
│   BindGroup          Pipeline           │
└────────────────────┬────────────────────┘
                     │
                     ▼
                GraphicsGraph
                     │
                     ▼
                    wgpu
```

普通渲染功能可以使用高层接口。

```rust
pass.draw_renderers(&opaque_queue);
```

特殊渲染功能可以使用更底层的抽象。

```rust
pass.set_pipeline(custom_pipeline);
pass.set_bind_group(0, custom_bindings);
pass.draw(0..3, 0..1);
```

高层接口最终通过底层抽象实现。开发者也能够基于这套底层抽象构造自己的高层绘制接口。

不过我不希望这里简单地复制一套 wgpu API。GraphicsCommand 应该提供 wgpu 本身没有替我们解决的能力，例如虚拟资源、资源读写声明、延迟执行和跨 Pass 依赖。

---

##### 五、ECS 与渲染管线的关系

既然第四点选择了 C，我建议先确立以下分工。

| 工作 | 主要负责者 |
|---|---|
| 收集场景数据 | ECS System |
| 提取渲染数据 | ECS System |
| 视锥剔除、LOD | ECS System |
| GPU 资产准备 | ECS System |
| RenderQueue 构建和排序 | ECS System |
| 决定使用哪些渲染算法 | RenderPipeline |
| 决定组织哪些 Pass | RenderPipeline |
| 描述 Pass 与资源访问 | GraphicsCommand |
| 分析资源依赖 | GraphicsGraph |
| 临时资源生命周期分析 | GraphicsGraph |
| GPU 命令编码与提交 | 执行层 |

这里有一个细节需要保留讨论空间。

例如未来我们支持 GPU Culling，那么剔除工作就有可能由 RenderPipeline 组织一个 ComputePass 来完成。上表描述的是默认职责，具体算法可以改变工作发生的位置。

ECS 也可以用于注册管线和扩展能力。例如：

```rust
app.add_plugins((
    GraphicsPlugin,
    ForwardPipelinePlugin,
    ShadowPlugin,
    SsaoPlugin,
    BloomPlugin,
));
```

但仅仅注册了 SSAO 功能，并不意味着 ECS Schedule 需要直接负责 SSAO Pass 的 GPU 执行顺序。这个顺序由管线组织方式及资源依赖共同决定。

##### 六、暂时不考虑渲染管线资产化

这一点我也认同。

现阶段我们完全可以通过 Rust 代码、Plugin 和 Resource 构造并配置管线。

未来需要资产化时，再考虑将可序列化的管线配置与运行时行为分离。现在只需要避免把所有参数硬编码到执行逻辑中，无需提前设计 PipelineAsset、序列化协议或者可视化编辑器。

---

##### 七、接下来我建议深入讨论 GraphicsCommand

经过这一轮，我认为我们已经基本明确了渲染系统的整体方向。

接下来有两个相互关联、而且会深刻影响后续设计的问题。

###### 问题一：GraphicsCommand 应该提供什么层次的抽象？

你怎么看上面的三个方案？

- **A.** 偏底层的图形指令抽象。
- **B.** 偏高层的渲染任务抽象。
- **C.** 分层设计，高层渲染接口建立在更通用的 GraphicsCommand 之上。

###### 问题二：GraphicsCommand 应该记录什么？

这一点甚至比第一个问题更加核心。

假设我们要绘制 1000 个物体，有两种不同的录制方式。

**方式一：记录具体的绘制指令。**

```rust
for item in render_queue {
    command.set_pipeline(item.pipeline);
    command.set_bind_group(0, item.bind_group);
    command.set_vertex_buffer(item.vertex_buffer);
    command.draw_indexed(item.indices);
}
```

**方式二：记录渲染任务，在执行阶段生成具体绘制指令。**

```rust
command.add_render_pass(
    OpaquePass {
        target,
        depth,
        render_queue,
    }
);
```

这两种设计对后续的图编译、合批、并行录制、GPU 资源准备、内存占用以及自定义 Pass 的扩展方式都会产生很大影响。

我目前倾向于以**记录渲染任务为主，同时允许 Pass 内部使用底层绘制指令**。

但在确定之前，我觉得有必要深入讨论一下这个选择。因为它实际上决定了我们未来的 GraphicsCommand、RenderPass 和 GraphicsGraph 三者之间的接口关系。

<a id="turn-21"></a>

### 第 21 轮　指令和任务、图如何获知访问、合批时机

**用户**

1. C 2. 在我的游戏开发经验中，我习惯Unity的那种CommandBuffer，其是记录指令，我也不好说记录指令和记录任务哪个更好，对于记录任务，如果具体的绘制指令是在Pass执行的时候才生成的，那GraphicsGraph在编译阶段怎么知道这个Pass会读写哪些资源？以及这种情况下合批应该在哪个阶段做？

**助手**

你提的这两个问题，恰好是设计 GraphicsGraph 时需要解决的两个核心问题。

我重新思考了一下上一轮提出的方案，也对照了 Unity 的 CommandBuffer、Render Graph 和我们当前的实现。我认为之前把「记录指令」和「记录任务」作为两个互斥的设计方向来讨论，有些不准确。

**我们完全可以保留你习惯的 CommandBuffer 式编程体验，同时让 GraphicsGraph 在编译阶段掌握完整的资源依赖，并支持延迟生成实际 GPU 指令。**

关键在于区分几个不同层次的工作。

---

#### 一、GraphicsGraph 如何在 Pass 执行之前知道资源读写？

我们先从一个具体的渲染场景开始。

假设有一条这样的渲染流程：

```text
DepthPrePass
     │
     ├── Depth ────────────────┐
     │                         │
     ▼                         │
   SSAO                        │
     │                         │
     └── AO ───────┐           │
                   ▼           ▼
                  OpaquePass
                      │
                      ▼
                   HDRColor
                      │
                      ▼
                    Bloom
                      │
                      ▼
                  FinalColor
```

对于 GraphicsGraph 来说，它在编译阶段最关心的信息是什么？

| Pass | Read | Write |
|---|---|---|
| DepthPrePass | 场景几何数据 | Depth |
| SSAO | Depth | AO |
| OpaquePass | Depth、AO、场景数据 | HDRColor |
| Bloom | HDRColor | FinalColor |

有了这些信息，GraphicsGraph 就可以进行：

- 依赖关系分析。
- 拓扑排序。
- 无用 Pass 裁剪。
- 资源生命周期分析。
- 临时资源复用。
- 满足条件的 Pass 合并。
- 资源访问冲突检查。

但是，它是否需要知道 OpaquePass 里面具体绘制了 1000 个物体，还是 5000 个物体？

是否需要知道最终调用了多少次 `draw_indexed()`？

对于上述大部分工作来说，都不需要。

**GraphicsGraph 需要提前知道资源访问契约，具体绘制指令则可以稍后生成。**

那么资源访问契约从哪里来？这里有几种实现方式。

##### 1.1 方案 A：通过分析已经记录的指令推导

这种方式很接近我们当前的 GraphicsCommand。

假设我们这样组织渲染：

```rust
let mut cmd = GraphicsCommand::new();

let depth = cmd.create_texture(depth_desc);
let ao = cmd.create_texture(ao_desc);
let color = cmd.create_texture(color_desc);

cmd.begin_render_pass("DepthPrePass");
cmd.set_depth_attachment(depth, Clear);
cmd.draw_renderers(&depth_queue);
cmd.end_render_pass();

cmd.begin_render_pass("SSAO");
cmd.set_color_attachment(ao, Clear);
cmd.set_texture(0, depth);
cmd.draw_fullscreen(ssao_material);
cmd.end_render_pass();

cmd.begin_render_pass("Opaque");
cmd.set_color_attachment(color, Clear);
cmd.set_depth_attachment(depth, ReadOnly);
cmd.set_texture(0, ao);
cmd.draw_renderers(&opaque_queue);
cmd.end_render_pass();
```

这里调用的所有方法都只是在记录指令。

可能生成这样的内部数据：

```rust
enum GraphicsInstruction {
    BeginRenderPass(RenderPassDesc),
    SetColorAttachment(ColorAttachment),
    SetDepthAttachment(DepthAttachment),
    SetTexture(TextureBinding),
    DrawRenderers(RenderQueueId),
    DrawFullscreen(MaterialId),
    DrawIndexed(DrawIndexedArgs),
    EndRenderPass,
}
```

随后 GraphicsGraph 遍历这些指令，分析资源读写。

```rust
match instruction {
    SetColorAttachment(attachment) => {
        // 根据 Load / Store 等语义分析读写
    }

    SetDepthAttachment(attachment) => {
        // 分析深度读写
    }

    SetTexture(binding) => {
        // 根据绑定类型分析读写
    }

    // ...
}
```

甚至可以在指令录制时就同步收集资源访问信息，省去后续遍历。

###### 优点

- 使用体验接近传统 CommandBuffer。
- 用户不需要重复声明资源。
- 指令和资源访问有机会保持一致。
- 能够在执行前检查、分析甚至重写指令。

###### 问题

如果我们写了下面这样的代码：

```rust
cmd.draw_mesh(mesh, material, transform);
```

而这个 Material 内部引用了：

```text
Material
├── AlbedoTexture
├── NormalTexture
├── ReflectionTexture
└── ShadowMap
```

那么 GraphicsGraph 怎么知道这些纹理被读取了？

如果 ReflectionTexture 恰好是另一个 Camera 在本帧生成的纹理，这个依赖就不能忽略。

再比如：

```rust
cmd.dispatch_compute(shader, groups);
```

仅仅从这一条指令，无法知道 Compute Shader 具体读取、写入了哪些 Buffer，除非我们同时掌握它的资源绑定信息和访问模式。

因此，**记录具体指令并不会天然解决资源依赖分析问题。** 我们仍然需要设计资源绑定及访问语义。

---

##### 1.2 方案 B：Pass 显式声明资源访问，执行时生成指令

这种设计通常会将 Pass 的构建与执行分成两个阶段。

例如：

```rust
graph.add_render_pass("SSAO", |builder| {
    let depth = builder.read_texture(depth);
    let ao = builder.write_color(ao);

    builder.execute(move |cmd| {
        cmd.set_texture(0, depth);
        cmd.draw_fullscreen(ssao_material);
    });
});
```

这里实际存在两个执行时机。

###### 构建阶段

```rust
let depth = builder.read_texture(depth);
let ao = builder.write_color(ao);
```

GraphicsGraph 立即得到：

```text
SSAO
    Read:  Depth
    Write: AO
```

此时还没有创建实际的 GPU 绘制指令。

###### 执行阶段

```rust
cmd.set_texture(0, depth);
cmd.draw_fullscreen(ssao_material);
```

此时 GraphicsGraph 已经完成编译，确定了资源分配、执行顺序等信息。

执行器可以将之前的虚拟资源句柄解析成实际 GPU 资源，再生成底层指令。

###### Unity 实际上也采用了类似设计

Unity 传统的 [CommandBuffer](https://docs.unity3d.com/6000.0/Documentation/ScriptReference/Rendering.CommandBuffer.html) 负责记录渲染指令。

而在 Unity 6 的 URP Render Graph 中，会通过以下接口声明资源访问：

```csharp
builder.UseTexture(source);
builder.SetRenderAttachment(destination, 0);
```

再通过 `SetRenderFunc` 设置执行时生成渲染指令的函数。

绘制场景物体时，同样存在 `UseRendererList` 与 `DrawRendererList` 两个阶段。

可以参考 Unity 官方的 [Render Graph Pass 文档](https://docs.unity3d.com/6000.0/Documentation/Manual/urp/render-graph-write-render-pass.html) 和 [RendererList 绘制文档](https://docs.unity3d.com/6000.0/Documentation/Manual/urp/render-graph-draw-objects-in-a-pass.html)。

所以你熟悉的 CommandBuffer 编程方式和 RenderGraph 的设计是可以共存的。

不过，这种方式也有一个我比较在意的问题。

###### 资源声明和实际访问可能不一致

例如：

```rust
builder.read_texture(depth);

builder.execute(move |cmd| {
    cmd.set_texture(0, depth);
    cmd.set_texture(1, normals); // 忘记声明
});
```

这会导致 GraphicsGraph 对资源依赖的认识出现错误。严重时，Normals 对应的物理内存可能已经被其他临时纹理复用了。

如果采用这种设计，我希望 KairosEngine 能利用 Rust 的类型系统尽可能避免这类错误。

例如概念上：

```rust
let depth: SampledTexture = builder.sample(depth);
let output: ColorAttachment = builder.color_attachment(ao);
```

执行阶段的接口只接受当前 Pass 已经声明并获得访问权限的资源。

```rust
cmd.set_texture(0, depth);
```

普通的 `GraphTexture` 无法直接传给 `set_texture()`。

具体还需要通过生命周期、可见性以及 Pass 身份校验来防止跨 Pass 误用。

---

##### 1.3 方案 C：录制高层指令，同时收集资源访问

这是我结合你的使用习惯之后，更倾向于采用的方案。

我们可以让用户继续使用 CommandBuffer 风格的接口：

```rust
let mut pass = cmd.begin_render_pass("SSAO");

pass.set_color_attachment(ao, Clear);
pass.set_texture(0, depth);
pass.draw_fullscreen(ssao_material);

pass.end();
```

但是在内部，调用 `set_texture()` 的时候，同时完成两件事。

```rust
pub fn set_texture(
    &mut self,
    slot: u32,
    texture: GraphTexture,
) {
    self.resources.sample(texture);

    self.instructions.push(
        SetTexture { slot, texture }
    );
}
```

调用 `set_color_attachment()` 时也一样。

```rust
pub fn set_color_attachment(
    &mut self,
    texture: GraphTexture,
    load: LoadAction,
) {
    self.resources.color_attachment(texture, load);

    self.attachments.push(
        ColorAttachment { texture, load }
    );
}
```

最终一个 Pass 可能包含如下数据。

```rust
struct RenderPass {
    name: PassName,

    accesses: Vec<ResourceAccess>,
    attachments: RenderAttachments,

    instructions: Vec<RenderInstruction>,
}
```

其中：

```text
accesses
    给 GraphicsGraph 编译使用

attachments
    描述 RenderPass 的附件及相关语义

instructions
    给后续准备和执行阶段使用
```

GraphicsGraph 编译时可以直接分析 `accesses`，无需理解每一条具体绘制指令。

对于高层绘制指令，其引用的 RenderQueue、Material 或绑定集合也需要提供完整的图资源访问摘要。

这样既保留了 CommandBuffer 的使用方式，又避免让开发者手动维护两份完全重复的资源声明。

---

#### 二、是否所有资源都应该交给 GraphicsGraph 管理？

这是前面那个问题进一步延伸出来的设计点。

假设一个场景有：

- 10000 个物体。
- 2000 个 Mesh。
- 500 个 Material。
- 1000 张贴图。

如果每一个 Pass 都需要把这些 Mesh、Texture 全部作为独立的图资源注册到 GraphicsGraph，再建立依赖关系，图的规模可能会非常大。

我认为我们需要区分资源的生命周期和依赖性质。

| 资源 | 管理方式 | GraphicsGraph 的关注点 |
|---|---|---|
| 普通 Mesh 顶点数据 | AssetSystem / GPU 准备 | 已准备好的只读数据 |
| 普通材质贴图 | AssetSystem / GPU 准备 | 已准备好的只读数据 |
| Shader | 资产与 Pipeline 特化 | GPU Pipeline 准备 |
| 本帧 Depth | GraphicsGraph | 读写顺序、生命周期 |
| ShadowMap | GraphicsGraph 或导入资源 | 跨 Pass 读写 |
| GBuffer | GraphicsGraph | 读写顺序、生命周期 |
| SSAO Texture | GraphicsGraph | 读写顺序、生命周期 |
| Camera RenderTexture | 持久资源导入图 | 跨 Camera 读写 |
| TAA History | 持久资源导入图 | 跨帧读写 |
| GPU Culling Buffer | GraphicsGraph | Compute 与 Draw 之间的依赖 |

这里最重要的判断依据是：

**这个资源的访问是否会影响本次图编译中的任务顺序、同步或资源生命周期。**

假设一张普通 AlbedoTexture 在进入渲染阶段之前就已经完成上传，并且在整个渲染帧中保持只读，GraphicsGraph 不一定需要为它单独建立资源节点。

我们可以通过帧内固定版本和强引用保证其可用性。

但是，如果同一个材质引用了本帧由 Reflection Camera 写入的 RenderTexture，那么即使它也是一个 Texture，也必须让 GraphicsGraph 知道这个依赖。

同样，如果 Mesh 的顶点数据是本帧 Compute Skinning 产生的，也需要表达相应的 Buffer 依赖。

这和我们前面已经完成的 AssetSystem 扩展能够很好地衔接。

---

#### 三、合批到底应该在哪个阶段进行？

这个问题我认为需要先区分几种容易混淆的优化。

| 优化 | 目的 | 建议负责模块 |
|---|---|---|
| DrawCall Batching | 减少绘制调用 | RenderQueue / Draw Preparation |
| GPU Instancing | 多个实例共用一次绘制 | Draw Preparation |
| Pipeline Sorting | 减少 Pipeline 切换 | RenderQueue |
| BindGroup Sorting | 减少绑定切换 | RenderQueue |
| RenderPass Merging | 减少底层 Pass 切换 | GraphicsGraph |
| Resource Aliasing | 降低临时资源占用 | GraphicsGraph |
| 冗余状态指令消除 | 避免重复设置相同状态 | 指令编码阶段 |

这些优化所需要的信息不同，不适合全部放在 GraphicsGraph 中完成。

##### 3.1 当前 KairosEngine 的合批方式

我重新看了当前的 [GraphicsGraph::optimize_nodes](../../kairos_graphics/src/graphics_graph/graph.rs#L296)。

它的核心逻辑可以简化成：

```rust
let mut instances = HashMap::new();

for draw in pass.draws {
    let key = (draw.mesh, draw.material);

    instances
        .entry(key)
        .or_default()
        .push(draw.local_to_world);
}
```

也就是根据 Mesh 和 Material 对绘制进行分组，然后使用 GPU Instancing 完成合批。

目前的流程实际上是：

```text
Extract
   │
   ▼
GraphicsCommand::draw()
   │
   ▼
GraphicsGraph::build()
   │
   ├── 合并 Pass
   ├── 裁剪 Pass
   └── Instancing 合批
   │
   ▼
RenderPipeline::handle_render_pass_node()
   │
   ├── 查询 Mesh / Material / Texture
   ├── 准备 Pipeline
   ├── 创建 Instance Buffer
   └── DrawIndexed
```

这里存在一个明确的问题。

###### 当前合批可能改变绘制顺序

假设我们有三个需要按顺序绘制的透明物体。

```text
原始绘制顺序

A1 → B1 → A2
```

其中 A1、A2 使用相同的 Mesh 和 Material。

按照当前实现进行分组后：

```text
Instancing(A1, A2) → B1
```

那么 A2 和 B1 的绘制顺序发生了变化，透明混合结果就可能错误。

虽然当前代码保留了每组首次出现的 `sort_id`，但它无法保留组与组之间原有的交错顺序。

根本原因是 GraphicsGraph 并不了解这些物体的绘制语义。

它不知道：

- 哪些对象允许重排。
- 哪些对象必须保持顺序。
- 哪些对象是透明物体。
- 哪些对象需要特殊的 Stencil 操作。
- 哪些对象拥有不同的 Shader Variant。
- 哪些实例数据可以被放入同一个 Instance Buffer。

这些信息主要属于 RenderQueue 和具体的绘制准备过程。

---

##### 3.2 我建议引入明确的 RenderQueue 和 Draw Preparation 阶段

假设我们有 1000 个物体需要渲染。

完整流程可以是：

```text
                  Scene / ECS
                       │
                       ▼
                    Extract
                       │
                       ▼
                 Render Instances
                    1000 个
                       │
                       ▼
               Visibility / Culling
                     720 个
                       │
                       ▼
                  LOD Selection
                       │
                       ▼
                 Build RenderQueue
                       │
           ┌───────────┴───────────┐
           ▼                       ▼
       OpaqueQueue           TransparentQueue
         600 个                   120 个
           │                       │
           ▼                       ▼
       状态与深度排序             从远到近排序
           │                       │
           ▼                       ▼
       允许兼容重排             保持排序约束
       Instancing              相邻兼容项合批
           │                       │
           ▼                       ▼
       80 Draws               105 Draws
           │                       │
           └───────────┬───────────┘
                       ▼
                 Prepared Draws
                       │
                       ▼
                  GPU Encoding
```

图中数量仅用于说明流程。

在这个设计中，一个 RenderQueue 可能包含：

```rust
struct RenderItem {
    mesh: Handle<Mesh>,
    material: Handle<Material>,
    sub_mesh: SubMeshIndex,
    instance: InstanceId,
    sort_key: SortKey,
}
```

合批后产生：

```rust
struct PreparedDraw {
    pipeline: PipelineId,
    mesh: GpuMeshId,
    bindings: BindingSetId,
    indices: Range<u32>,
    instances: Range<u32>,
}
```

执行阶段只需要：

```rust
for draw in prepared_draws {
    pass.set_pipeline(draw.pipeline);
    pass.set_bindings(draw.bindings);
    pass.set_mesh(draw.mesh);

    pass.draw_indexed(
        draw.indices,
        draw.instances,
    );
}
```

这样，绘制执行阶段就可以非常简单。

它不需要在热路径上反复查询 ECS World、判断资产是否加载、分析材质、决定哪些物体能合批。

---

#### 四、合批应该发生在 GraphicsGraph 编译之前还是之后？

这个问题其实比「由谁合批」更加微妙。

我们有三种选择。

##### 方案 A：在图构建之前合批

```text
Extract
   ↓
Culling
   ↓
RenderQueue
   ↓
Batching
   ↓
GraphicsCommand
   ↓
Graph Compile
   ↓
Execute
```

优点是简单、直接，也容易利用 ECS 并行准备。

但是存在几个问题。

例如，一个物体可能同时参与：

- ShadowPass
- DepthPrePass
- ForwardOpaquePass

这三个 Pass 的合批条件可能不同。

两个不同材质的物体，在颜色绘制时可能无法合批，但是在使用相同深度 Shader 且没有特殊 Alpha Clip 等差异时，可能可以在 DepthPrePass 中合批。

此外，如果某个 Pass 最终被 GraphicsGraph 裁剪掉了，那么之前为其进行的合批和 GPU 数据准备就浪费了。

##### 方案 B：在图编译之后合批

```text
Extract
   ↓
Culling
   ↓
RenderQueue
   ↓
GraphicsCommand
   ↓
Graph Compile
   ↓
Batching
   ↓
Prepare Draw
   ↓
Execute
```

优点是我们已经知道：

- 哪些 Pass 最终需要执行。
- 最终的附件格式和采样参数。
- 每个 Pass 使用什么绘制策略。
- 哪些绘制队列真正需要准备。

问题是，如果合批过程又产生了新的图资源依赖，就需要重新考虑图的编译结果。

例如合批后才发现需要增加一个 ComputePass 来生成 Instance Buffer，这显然就太晚了。

##### 方案 C：分成逻辑准备和物理准备两个阶段

这是我目前最推荐的方式。

```text
┌─────────────────────────────────────┐
│         ECS Render Systems          │
│                                     │
│     Extract                         │
│     Visibility                      │
│     LOD                             │
│     Build RenderQueue               │
│     收集资源需求                      │
└──────────────────┬──────────────────┘
                   │
                   ▼
┌─────────────────────────────────────┐
│          Render Pipeline            │
│                                     │
│     构建 GraphicsCommand             │
│     确定 Pass 和绘制策略              │
│     引用 RenderQueue                 │
│     声明资源读写                      │
└──────────────────┬──────────────────┘
                   │
                   ▼
┌─────────────────────────────────────┐
│          GraphicsGraph              │
│                                     │
│     Dependency Analysis             │
│     Pass Culling                    │
│     Resource Planning               │
│     Pass Merging                    │
│     Execution Planning              │
└──────────────────┬──────────────────┘
                   │
                   ▼
┌─────────────────────────────────────┐
│          Draw Preparation           │
│                                     │
│     Pipeline Specialization         │
│     Sorting                         │
│     Batching / Instancing           │
│     Instance Buffer Preparation     │
│     Binding Preparation             │
└──────────────────┬──────────────────┘
                   │
                   ▼
┌─────────────────────────────────────┐
│             Execution               │
│                                     │
│     Encode                          │
│     Submit                          │
│     Present                         │
└─────────────────────────────────────┘
```

这里最重要的约束是：

**图编译完成后，Draw Preparation 可以决定如何绘制，但不能再引入未声明的跨 Pass 资源依赖。**

例如：

- 将 1000 个物体合并为 100 个 DrawCall，可以。
- 决定使用哪一个兼容的 GPU Pipeline，可以。
- 从已经预留的上传缓冲区分配 Instance 数据，可以。
- 突然决定读取另一个 Pass 的输出纹理，不可以。
- 突然增加一个 GPU Culling ComputePass，不可以。

对于后两种情况，必须在构建图时就表达出来。

另外，这些阶段是逻辑上的先后约束。对于不依赖图编译结果的工作，例如部分排序、资产准备、兼容性分析，完全可以提前进行或并行执行。

---

#### 五、我们是否可以保留 CommandBuffer 的体验，同时让引擎自动合批？

我认为完全可以，而且这应该成为 KairosEngine 的一个核心设计目标。

关键在于 **GraphicsCommand 支持不同粒度的指令。**

例如我们可以提供以下三种绘制能力。

##### 5.1 DrawRenderers：绘制一个队列

```rust
let mut pass = cmd.begin_render_pass("Opaque");

pass.set_color_attachment(color, Clear);
pass.set_depth_attachment(depth, Clear);

pass.draw_renderers(
    opaque_queue,
    DrawSettings::opaque(),
);

pass.end();
```

这条指令表达的是绘制一个队列。

它背后可能有 1000 个物体，最终生成 100 个 DrawCall。

引擎拥有完整的排序和合批空间。

##### 5.2 DrawMesh：显式提交一个物体

```rust
pass.draw_mesh(mesh_a, material_a, transform_a);
pass.draw_mesh(mesh_b, material_b, transform_b);
pass.draw_mesh(mesh_a, material_a, transform_c);
```

这和当前 GraphicsCommand 的使用方式非常接近。

我建议默认保留调用顺序，在能够保证绘制语义的情况下，允许引擎进行相邻合批。

如果开发者明确允许重排，则可以提供相应的排序与合批策略。

##### 5.3 DrawIndexed：显式控制 GPU 绘制

```rust
pass.set_pipeline(pipeline);
pass.set_bind_group(0, bindings);
pass.set_vertex_buffer(0, vertices);
pass.set_index_buffer(indices);

pass.draw_indexed(0..36, 0..100);
```

这种情况下，开发者已经明确指定了绘制行为。

引擎应当尊重其指令顺序和绘制参数，可以消除冗余状态切换，但不应该擅自改变绘制的含义。

三者可以共存。

| 指令 | 控制粒度 | 引擎优化空间 |
|---|---|---|
| `draw_renderers()` | 渲染队列 | 最大，可根据策略排序与合批 |
| `draw_mesh()` | 单个物体 | 有限，受顺序和兼容性约束 |
| `draw_indexed()` | 具体绘制调用 | 最小，主要优化状态设置 |

甚至可以在同一个 Pass 中混用。

```rust
let mut pass = cmd.begin_render_pass("Scene");

pass.set_color_attachment(color, Clear);
pass.set_depth_attachment(depth, Clear);

pass.draw_renderers(opaque_queue, opaque_settings);

pass.draw_mesh(skybox, sky_material, transform);

pass.draw_renderers(transparent_queue, transparent_settings);

pass.end();
```

这里每条高层指令都有明确的顺序含义。引擎可以在每个允许优化的队列内部进行合批，同时保留队列之间的相对顺序。

---

#### 六、那么我们还有必要设计一个专门的 RenderPass Trait 吗？

经过上面的讨论，我反而觉得这个问题可以重新考虑一下。

如果我们拥有表达能力足够强的 GraphicsCommand，那么很多 Pass 本身完全可以只是一个普通的 Rust 函数。

例如：

```rust
fn render_ssao(
    cmd: &mut GraphicsCommand,
    depth: GraphTexture,
    normals: GraphTexture,
    settings: &SsaoSettings,
) -> GraphTexture {
    let ao = cmd.create_texture(
        TextureDesc::r8_unorm(settings.size)
    );

    let mut pass = cmd.begin_render_pass("SSAO");

    pass.set_color_attachment(ao, Clear);
    pass.set_texture(0, depth);
    pass.set_texture(1, normals);
    pass.draw_fullscreen(settings.material);

    pass.end();

    ao
}
```

在 ForwardPipeline 中：

```rust
let depth = render_depth_prepass(cmd, scene);
let normals = render_normals(cmd, scene);

let ao = render_ssao(
    cmd,
    depth,
    normals,
    &self.ssao,
);

let color = render_opaque(
    cmd,
    scene,
    depth,
    ao,
);
```

用户新增一个 SSAO 功能，只需要组合已有的 GraphicsCommand 指令。

不需要：

- 新增 GraphNode 枚举分支。
- 实现一个强制性的 RenderPass Trait。
- 注册一个新的图执行器。
- 修改 GraphicsGraph。
- 编写底层 wgpu 代码。

只有当现有 GraphicsCommand 无法表达某种新操作的时候，才需要扩展更底层的能力。

这也很符合你上一轮提到的开源引擎的定位。

当然，对于需要持久状态、初始化、历史资源或者插件化注册的渲染功能，仍然可以使用结构体、Trait、Resource 和 System 来组织。我们无需强制所有 Pass 都使用同一种形式。

---

#### 七、我目前的整体建议

经过这一轮讨论，我会调整之前的建议。

**保留 GraphicsCommand 作为渲染管线的核心公共抽象，采用指令录制模式，允许指令延迟展开。**

具体来说：

```text
GraphicsCommand 录制阶段
    │
    ├── 记录渲染指令
    ├── 收集资源访问
    ├── 创建虚拟资源
    └── 引用 RenderQueue
    │
    ▼
GraphicsGraph 编译阶段
    │
    ├── 分析资源依赖
    ├── 裁剪无效任务
    ├── 规划资源生命周期
    └── 生成执行计划
    │
    ▼
Draw Preparation 阶段
    │
    ├── 展开高层绘制指令
    ├── 排序与合批
    ├── 准备 GPU Pipeline
    └── 准备具体绘制数据
    │
    ▼
Execution 阶段
    │
    ├── 解析实际 GPU 资源
    ├── 编码底层指令
    └── 提交 GPU
```

这样我们能够同时获得：

- 熟悉的 CommandBuffer 编程体验。
- 完整的 FrameGraph 编译能力。
- 高层渲染指令的自动合批能力。
- 低层渲染指令的精确控制能力。
- 未来 CPU 并行准备和并行录制的扩展空间。

---

#### 八、接下来还有一个非常关键的问题

现在我想和你进一步讨论 GraphicsCommand 内部的设计。

假设我们最终决定采用指令录制方式，那么这些指令应该如何存储、如何扩展？

###### A. 统一的指令枚举

```rust
enum GraphicsInstruction {
    DrawMesh(DrawMesh),
    DrawRenderers(DrawRenderers),
    DrawIndexed(DrawIndexed),
    Dispatch(Dispatch),
    CopyTexture(CopyTexture),
    // ...
}
```

优点是结构简单、静态分发、容易分析，缺点是扩展指令需要修改引擎。

###### B. 基于 Trait 的可扩展指令

```rust
trait RenderCommand {
    fn prepare(&self, context: &mut PrepareContext);

    fn encode(&self, context: &mut EncodeContext);
}
```

允许用户定义自己的指令，但需要考虑动态分发、内存布局、资源声明和优化能力。

###### C. 固定底层指令集，高层指令允许扩展

```text
可扩展的高层绘制指令
    DrawRenderers
    DrawMesh
    DrawParticles
    DrawTerrain
    DrawCustom
          │
          ▼
固定的底层图形指令
    SetPipeline
    SetBindGroup
    SetVertexBuffer
    DrawIndexed
    Dispatch
    CopyTexture
```

我目前倾向于 C。

不过，我觉得这里还有一个比选用 `enum` 还是 `trait` 更值得优先确定的问题：

**我们希望 GraphicsCommand 本身是一套尽可能通用、独立于场景概念的图形指令系统，还是允许它直接理解 Mesh、Material、RenderQueue、Camera 等引擎渲染概念？**

这个选择很可能会决定未来 `kairos_graphics` 的模块划分、依赖方向，以及我们是否需要进一步拆分出一个更底层的图形模块。

<a id="turn-22"></a>

### 第 22 轮　Pass 访问凭证、B1 与 B2、移动端可选排序

**用户**

一、看起来似乎方案B+Rust类型系统的代码风格看起来更好？
四、C
八、说实话我拿不太准
另外，我觉得可以有RenderQueue概念，但在我的游戏开发经验中，在手机端，不透明物体渲染排不排序对性能几乎没有影响，所以我们可以有RenderQueue，但具体做不做渲染排序，该怎么排序应该可配置

**助手**

我觉得你对方案 B 的直觉是有道理的。尤其是考虑到我们使用的是 Rust，完全可以利用类型系统，让资源声明既成为 GraphicsGraph 编译所需的信息，又成为后续录制指令的访问凭证。

另外，关于移动端排序的问题，我之前确实把排序描述得过于理所当然了。排序本身也有 CPU 开销、内存访问开销，实际收益还取决于 GPU 架构、场景复杂度、Overdraw 和状态切换成本。

我们可以保留 RenderQueue，同时将排序作为独立、可配置的渲染策略。

我想根据你这轮的反馈，进一步收敛一下设计。

#### 一、采用方案 B + Rust 类型系统

我重新考虑了 B 和 C 两种方案。

上一轮我倾向于 C，主要是为了减少重复声明，让使用者能够保持 CommandBuffer 的编程习惯。

但实际上，方案 B 结合 Rust 类型系统，可以同时解决这两个问题，而且接口的语义更加清晰。

我刚才还在仓库之外写了一个最小 Rust 原型，实际验证了一下这种接口的可行性。

##### 1.1 理想的使用方式

以 SSAO 为例。

```rust
fn render_ssao(
    cmd: &mut GraphicsCommand,
    depth: GraphTexture,
    normals: GraphTexture,
    settings: &SsaoSettings,
) -> GraphTexture {
    let ao = cmd.create_texture(
        TextureDesc::r8_unorm(settings.size)
    );

    cmd.render_pass("SSAO", |mut pass| {
        let depth = pass.sample(depth);
        let normals = pass.sample(normals);

        pass.color_attachment(ao, Clear);

        pass.execute(move |cmd| {
            cmd.set_pipeline(settings.pipeline);
            cmd.set_texture(0, depth);
            cmd.set_texture(1, normals);
            cmd.draw_fullscreen();
        });
    });

    ao
}
```

这里有一个我很喜欢的设计。

```rust
let depth = pass.sample(depth);
```

这一行代码实际上同时完成了三件事：

1. 向 GraphicsGraph 声明当前 Pass 需要读取 Depth。
2. 声明具体的访问方式为纹理采样。
3. 获得一个具有采样权限的资源句柄。

而且通过 Rust 的变量遮蔽，使用者甚至不需要额外起名字。

进入执行函数之后：

```rust
cmd.set_texture(0, depth);
```

此时的 `depth` 已经具有明确的访问语义。

##### 1.2 可以通过类型系统表达资源访问权限

例如我们可以设计：

```rust
pub struct GraphTexture { /* ... */ }

pub struct SampledTexture<'pass> { /* ... */ }
pub struct StorageTexture<'pass> { /* ... */ }
pub struct ColorAttachment<'pass> { /* ... */ }
pub struct DepthAttachment<'pass> { /* ... */ }

pub struct GraphBuffer { /* ... */ }

pub struct VertexBuffer<'pass> { /* ... */ }
pub struct IndexBuffer<'pass> { /* ... */ }
pub struct UniformBuffer<'pass> { /* ... */ }
pub struct StorageBuffer<'pass> { /* ... */ }
```

用户通过 Pass Builder 获取具有特定访问能力的资源。

```rust
let albedo = pass.sample(albedo);
let vertices = pass.vertex_buffer(vertices);
let indices = pass.index_buffer(indices);
let instances = pass.read_storage_buffer(instances);
```

对应的指令接口只接受正确的资源类型。

```rust
fn set_texture(
    &mut self,
    slot: u32,
    texture: SampledTexture<'pass>,
);

fn set_vertex_buffer(
    &mut self,
    slot: u32,
    buffer: VertexBuffer<'pass>,
);
```

这样就可以阻止很多错误。

```rust
// 正确
let depth = pass.sample(depth);
cmd.set_texture(0, depth);
```

```rust
// 错误：资源未经声明
cmd.set_texture(0, graph_texture);
```

```rust
// 错误：资源访问方式不匹配
let output = pass.color_attachment(color, Clear);
cmd.set_texture(0, output);
```

理想情况下，这些错误直接无法通过编译。

##### 1.3 甚至可以限制资源只能在当前 Pass 内使用

这一点是我刚才重点验证的内容。

假设用户在 Pass A 中获得了一个读取凭证，又尝试在 Pass B 中使用它。

```rust
cmd.render_pass("A", |mut pass_a| {
    let depth = pass_a.sample(depth);

    // 尝试在另一个 Pass 使用
    other.render_pass("B", |pass_b| {
        pass_b.commands().set_texture(0, depth);
    });
});
```

通过高阶生命周期约束（HRTB）和具有不变生命周期的类型，可以让每个 Pass 拥有独立的资源访问作用域。

例如：

```rust
pub fn render_pass(
    &mut self,
    name: &str,
    build: impl for<'pass> FnOnce(PassBuilder<'pass>),
);
```

我实际验证了以下几个场景。

| 使用方式 | Rust 编译结果 |
|---|---|
| 使用当前 Pass 已声明的资源 | 通过 |
| 直接使用未经声明的 GraphTexture | 编译失败 |
| 使用其他 Pass 获得的资源访问凭证 | 编译失败 |
| 开始录制指令后继续添加资源声明 | 编译失败 |

这里需要说明一下，刚才验证的是**同步录制指令、延迟执行指令**的最小原型。上面 `pass.execute()` 那种需要将闭包长期保存到图中的版本，还要进一步解决闭包存储、生命周期擦除和跨线程传递的问题。

另外，纹理的实际格式、设备能力、动态绑定集合内部的资源依赖等问题，依然需要在相应的准备或图编译阶段验证。

---

#### 二、方案 B 其实还可以进一步拆成两种实现方式

这是我刚才写 Rust 原型时意识到的一个问题。

我们选择了显式声明资源访问，但这并不意味着我们必须延迟执行用户写的 Rust 闭包。

##### B1. 声明资源，延迟调用执行函数

```rust
cmd.render_pass("SSAO", |mut pass| {
    let depth = pass.sample(depth);

    pass.color_attachment(ao, Clear);

    pass.execute(move |cmd| {
        cmd.set_texture(0, depth);
        cmd.draw_fullscreen(material);
    });
});
```

执行时间：

```text
构建 GraphicsGraph
    ├── 声明资源
    └── 保存 execute 闭包
             │
             ▼
       Graph Compile
             │
             ▼
       Graph Execute
    ├── 调用 execute 闭包
    └── 生成 GPU 指令
```

优点：

- 被裁剪的 Pass 无需执行其指令生成逻辑。
- 可以直接在执行阶段编码指令。
- 不需要保存完整的中间指令列表。
- 对动态绘制逻辑比较友好。

缺点：

- Rust 闭包生命周期管理更加复杂。
- 跨帧并行要求闭包捕获的数据具有安全的所有权。
- 如果通过动态分发保存闭包，需要考虑额外分配。
- 图编译器很难分析闭包内部的行为。
- 指令调试、检查、捕获和回放需要额外设计。

##### B2. 声明资源，立即录制抽象指令，延迟执行

```rust
cmd.render_pass("SSAO", |mut pass| {
    let depth = pass.sample(depth);

    pass.color_attachment(ao, Clear);

    let mut cmd = pass.commands();

    cmd.set_texture(0, depth);
    cmd.draw_fullscreen(material);
});
```

执行时间：

```text
构建 GraphicsCommand
    ├── 声明资源
    └── 录制抽象指令
             │
             ▼
       Graph Compile
             │
             ▼
       Draw Preparation
             │
             ▼
       Graph Execute
    └── 将抽象指令编码为 GPU 指令
```

优点：

- 接近你熟悉的 CommandBuffer 编程习惯。
- 生命周期限制可以集中在录制期间。
- 构建结束后可以只保存自持有的数据。
- 方便跨线程移交。
- 可以查看、分析、调试已经录制的指令。
- 可以在执行之前展开高层绘制指令。

缺点：

- 需要中间指令的存储空间。
- 被裁剪的 Pass 已经付出了一部分录制成本。
- 需要定义抽象指令及其解释执行方式。

###### 两种方式的比较

| 特性 | B1 延迟闭包 | B2 立即录制 |
|---|---|---|
| 显式资源声明 | 支持 | 支持 |
| Rust 类型安全 | 支持，但实现更复杂 | 比较自然 |
| CommandBuffer 使用体验 | 接近 | 更接近 |
| 跨帧数据移交 | 需要约束闭包捕获 | 相对简单 |
| 指令可检查性 | 较弱 | 强 |
| 中间指令存储 | 较少 | 更多 |
| 被裁剪 Pass 的录制成本 | 较低 | 较高 |
| 动态执行逻辑 | 灵活 | 需要相应指令支持 |

**考虑到 KairosEngine 当前的实现、你习惯的开发方式，以及未来跨帧并行的目标，我现在更倾向于 B2。**

尤其是如果我们支持：

```rust
cmd.draw_renderers(opaque_queue);
```

那么即使这个队列中有 10000 个物体，录制阶段也只需要记录一条高层指令和一个队列引用。

真正昂贵的绘制展开、排序、合批和 GPU 资源准备仍然可以在图编译完成之后进行。

这样能够保留 B1 的一部分主要优势。

---

#### 三、RenderQueue 应该如何设计？

我非常认同将排序作为可配置行为的方向。

我们首先需要明确 RenderQueue 的定义。

**RenderQueue 是一组待绘制对象的集合，描述哪些对象参与某次绘制。**

排序、合批、过滤和绘制策略是可以分别讨论的行为。

例如：

```rust
pub struct RenderQueue {
    items: Vec<RenderItem>,
}
```

```rust
pub struct RenderItem {
    pub mesh: Handle<Mesh>,
    pub material: Handle<Material>,
    pub sub_mesh: SubMeshIndex,
    pub instance: InstanceId,
}
```

RenderQueue 本身甚至可以完全不包含任何排序逻辑。

由使用这个队列的绘制指令决定如何处理。

##### 3.1 排序策略

例如：

```rust
pub enum SortingMode {
    None,
    FrontToBack,
    BackToFront,
    Pipeline,
    Material,
    PipelineThenDepth,
}
```

更准确地说，我可能会把 `None` 命名为 `PreserveOrder`，明确表达保持输入顺序。

| 策略 | 行为 | 主要目的 |
|---|---|---|
| PreserveOrder | 保持输入顺序 | 避免排序开销 |
| FrontToBack | 从近到远 | 尝试降低 Overdraw |
| BackToFront | 从远到近 | 满足常规透明混合需求 |
| Pipeline | 按 Pipeline 分组 | 降低 Pipeline 切换 |
| Material | 按材质分组 | 降低材质绑定切换 |
| PipelineThenDepth | 先按 Pipeline，再按深度 | 平衡状态切换与深度剔除 |

未来可以支持自定义排序键，但我觉得第一版没有必要把策略接口设计得特别复杂。

##### 3.2 合批策略

合批也应该是独立可配置的行为。

```rust
pub enum BatchingMode {
    Disabled,
    Instancing,
    // 后续扩展
}
```

例如：

```rust
pub struct DrawSettings {
    pub sorting: SortingMode,
    pub batching: BatchingMode,
}
```

使用时：

```rust
cmd.draw_renderers(
    opaque_queue,
    DrawSettings {
        sorting: SortingMode::PreserveOrder,
        batching: BatchingMode::Instancing,
    },
);
```

或者：

```rust
cmd.draw_renderers(
    transparent_queue,
    DrawSettings {
        sorting: SortingMode::BackToFront,
        batching: BatchingMode::Disabled,
    },
);
```

这里有一个很重要的设计细节。

##### 3.3 不排序和允许重排是两种不同的语义

假设当前队列为：

```text
A B A C B A
```

相同字母表示满足 Instancing 条件的物体。

如果选择保持顺序：

```text
A B A C B A
```

这些物体无法直接合并成三个批次。

如果允许重排：

```text
A A A B B C
```

那么就可以得到：

```text
[A×3] [B×2] [C×1]
```

这里即使没有调用传统的排序算法，而是通过 HashMap 对物体进行分组，实际上也改变了绘制顺序。

所以我们需要区分三个概念：

- 是否需要显式排序。
- 是否允许绘制对象改变顺序。
- 是否启用合批。

**允许重排但不要求排序**，可能恰好是很多移动端不透明物体渲染所需要的模式。

它可以避免额外的深度排序，同时允许通过分组实现 Instancing。

因此我会进一步调整设计。

```rust
pub enum DrawOrder {
    Preserve,
    Unordered,
    FrontToBack,
    BackToFront,
    ByPipeline,
    ByMaterial,
}
```

```rust
pub enum BatchingMode {
    Disabled,
    Instancing,
}
```

对应的行为：

| DrawOrder | Batching | 结果 |
|---|---|---|
| Preserve | Disabled | 原始顺序逐个绘制 |
| Preserve | Instancing | 保持顺序，仅合并相邻兼容项 |
| Unordered | Disabled | 无顺序要求，可以直接绘制 |
| Unordered | Instancing | 允许全局分组，不要求深度排序 |
| FrontToBack | Instancing | 按深度排序，在顺序约束内合批 |
| BackToFront | Instancing | 从远到近，在顺序约束内合批 |
| ByPipeline | Instancing | 按 Pipeline 分组并尝试合批 |

这也能够解决我们当前 `GraphicsGraph::optimize_nodes()` 无条件全局分组的问题。

##### 3.4 这些策略应该由谁配置？

我认为最自然的位置是 RenderPipeline 中具体的 Pass。

例如：

```rust
pub struct ForwardSettings {
    pub opaque: DrawSettings,
    pub transparent: DrawSettings,
    pub shadow: DrawSettings,
}
```

移动端可以这样配置：

```rust
let settings = ForwardSettings {
    opaque: DrawSettings {
        order: DrawOrder::Unordered,
        batching: BatchingMode::Instancing,
    },

    transparent: DrawSettings {
        order: DrawOrder::BackToFront,
        batching: BatchingMode::Disabled,
    },

    shadow: DrawSettings {
        order: DrawOrder::Unordered,
        batching: BatchingMode::Instancing,
    },
};
```

而某些桌面端项目，如果实际测量发现深度排序有收益，可以自行开启。

同一个 RenderQueue 也可以被不同 Pass 使用，并采用不同的绘制策略。

例如：

```rust
shadow_pass.draw_renderers(queue, shadow_settings);

depth_pass.draw_renderers(queue, depth_settings);

opaque_pass.draw_renderers(queue, opaque_settings);
```

当然，如果某些物体具有特定顺序要求，队列构建和绘制策略必须共同保留这些约束。

未来我们还可以通过 Profiler 观测：

- Queue Build Time
- Sort Time
- Batch Time
- DrawCall Count
- Instance Count
- Pipeline Switch Count
- GPU Pass Time

让项目开发者根据实际性能数据决定是否启用某种策略。

---

#### 四、关于上一轮第八个问题，我认为现在不需要急着决定 enum 还是 Trait

你拿不准很正常，因为我上一轮实际上把两个层次不同的问题放在了一起。

一个是：

> GraphicsCommand 应该具备哪些能力？

另一个是：

> 这些能力应该通过什么数据结构实现？

后者属于实现设计，我们完全可以在明确前者以后再决定。

我想换一个角度讨论这个问题。

##### 4.1 GraphicsCommand 是否应该知道 Mesh 和 Material？

我们可以对照两个真实场景。

###### 场景一：绘制普通游戏物体

```rust
cmd.draw_mesh(
    mesh,
    material,
    transform,
);
```

这是引擎开发者非常自然的使用方式。

###### 场景二：实现 GPU 粒子系统

```rust
cmd.compute_pass("Simulate", |mut pass| {
    let particles = pass.read_write_buffer(particles);

    let mut cmd = pass.commands();

    cmd.set_pipeline(simulate_pipeline);
    cmd.set_storage_buffer(0, particles);
    cmd.dispatch(groups);
});
```

随后：

```rust
cmd.render_pass("Particles", |mut pass| {
    let particles = pass.read_storage_buffer(particles);
    let args = pass.indirect_buffer(indirect_args);

    pass.color_attachment(color, Load);

    let mut cmd = pass.commands();

    cmd.set_pipeline(particle_pipeline);
    cmd.set_storage_buffer(0, particles);
    cmd.draw_indirect(args);
});
```

这个场景甚至可能完全不需要普通的 Mesh、Material、RenderQueue。

两种场景我们都希望支持。

那么可以考虑让 GraphicsCommand 提供一套基础指令能力，再提供建立在基础能力之上的场景绘制接口。

```text
┌──────────────────────────────────────────────────┐
│                RenderPipeline                    │
│                                                  │
│        Forward / Deferred / Custom                │
└───────────────────────┬──────────────────────────┘
                        │
            ┌───────────┴──────────┐
            ▼                      │
┌───────────────────────┐          │
│   Scene Rendering     │          │
│                       │          │
│   draw_mesh           │          │
│   draw_renderers      │          │
│   draw_skybox         │          │
│   draw_fullscreen     │          │
└───────────┬───────────┘          │
            │                      │
            └───────────┬──────────┘
                        ▼
┌──────────────────────────────────────────────────┐
│                GraphicsCommand                   │
│                                                  │
│   RenderPass     ComputePass      CopyPass       │
│   Texture        Buffer           Pipeline       │
│   Draw           Dispatch         Bindings       │
└───────────────────────┬──────────────────────────┘
                        ▼
                  GraphicsGraph
```

从使用者视角，两层接口甚至可以拥有完全一致的调用风格。

```rust
cmd.draw_renderers(queue, settings);
cmd.draw_mesh(mesh, material, transform);

cmd.set_pipeline(pipeline);
cmd.draw_indexed(indices, instances);
```

Rust 的扩展 Trait 就能够提供这种使用体验。

例如：

```rust
pub trait DrawMeshExt {
    fn draw_mesh(
        &mut self,
        mesh: Handle<Mesh>,
        material: Handle<Material>,
        transform: float4x4,
    );
}
```

不过，扩展 Trait 只解决接口组织问题，高层指令如何保存、何时展开、如何准备资源，仍然需要独立设计。

我倾向于先确立以下原则：

- 底层图编译器无需理解 Mesh、Material、Camera、LOD 等场景概念。
- 高层绘制接口可以直接使用这些引擎概念。
- 高层绘制指令可以延迟到 Draw Preparation 阶段展开。
- 用户能够完全绕过高层绘制接口，直接使用基础图形指令。
- 暂时不要求引入额外 crate。

至于最终内部采用枚举、Trait、类型擦除还是其他方式，可以留到详细设计阶段进行比较。

---

#### 五、目前已经形成的架构

结合前几轮讨论，我认为我们已经逐渐形成了一套比较清晰的渲染架构。

| 设计项 | 当前方向 |
|---|---|
| 内置与自定义管线 | 使用同一套公共图形抽象 |
| RenderPipeline | 统一组织多个 Camera 与渲染流程 |
| 编辑器 View | 可独立录制 GraphicsCommand |
| 管线资产化 | 暂不实施 |
| GraphicsCommand | 分层抽象，兼顾高层和底层绘制 |
| 资源访问 | 显式声明，利用 Rust 类型系统约束 |
| GraphicsGraph | 完整 FrameGraph |
| RenderQueue | 待绘制对象集合 |
| 排序 | 独立可配置，允许关闭 |
| 合批 | 独立可配置，遵守顺序约束 |
| Draw Preparation | 图编译前后分阶段准备 |
| 跨帧并行 | 独立渲染执行环境 |
| GPU 资产管理 | 建立在已扩展的 AssetSystem 上 |

尚未完全确定的是指令的存储、延迟执行方式以及底层资源模型。

---

#### 六、下一步我建议重点讨论 GraphicsGraph 的资源模型

我认为现在有两个问题最值得继续深入。

###### 1. 方案 B 的具体实现方式

你更倾向于哪种？

**B1：声明资源 + 延迟执行闭包**

```rust
cmd.render_pass("SSAO", |mut pass| {
    let depth = pass.sample(depth);

    pass.color_attachment(ao, Clear);

    pass.execute(move |cmd| {
        cmd.set_texture(0, depth);
        cmd.draw_fullscreen(material);
    });
});
```

**B2：声明资源 + 立即录制抽象指令**

```rust
cmd.render_pass("SSAO", |mut pass| {
    let depth = pass.sample(depth);

    pass.color_attachment(ao, Clear);

    let mut cmd = pass.commands();

    cmd.set_texture(0, depth);
    cmd.draw_fullscreen(material);
});
```

目前我推荐 B2。

###### 2. 图资源是否应该具备版本语义？

这是构建完整 FrameGraph 时一个非常关键的问题。

例如我们有一个颜色纹理，依次执行：

```text
Opaque → Skybox → Transparent → PostProcess
```

有两种表达方式。

**方式 A：可变资源。**

```rust
opaque_pass(cmd, color);
skybox_pass(cmd, color);
transparent_pass(cmd, color);
post_process(cmd, color);
```

四个 Pass 操作同一个逻辑资源，GraphicsGraph 根据访问类型和录制顺序分析依赖。

**方式 B：版本化资源。**

```rust
let color = opaque_pass(cmd);
let color = skybox_pass(cmd, color);
let color = transparent_pass(cmd, color);
let color = post_process(cmd, color);
```

每一次写入都会产生一个新的逻辑资源版本。

```text
Color v0
    │
    ▼
 Opaque
    │
Color v1
    │
    ▼
 Skybox
    │
Color v2
    │
    ▼
Transparent
    │
Color v3
    │
    ▼
PostProcess
    │
Color v4
```

这些逻辑版本并不意味着一定要分配五张物理纹理。在满足生命周期和读写条件时，它们完全可以复用同一张物理纹理。

版本化设计会影响资源依赖分析、Pass 裁剪、并行建图、跨 GraphicsCommand 资源引用，以及 Rust 类型系统能够提供的安全保证。

**我认为这个问题比现在决定底层指令使用 enum 还是 Trait 更值得优先讨论。**

<a id="turn-23"></a>

### 第 23 轮　选定 B2，比较五个资源版本化场景与物理复用

**用户**

1. B2 2. 我没太理解资源版本化具体能解决什么问题，能不能举几个实际的渲染场景对比一下这两种方案？以及如果采用B，GraphicsGraph怎么判断哪些版本可以复用同一张物理纹理？

**助手**

好，先确定 **B2：显式声明资源访问 + 立即录制抽象指令 + 延迟生成 GPU 指令**。

关于资源版本化，我觉得确实需要深入讨论一下。上一轮举的 Opaque → Skybox → Transparent 的例子其实不太能体现版本化的优势，因为在这个场景下，两种方案都能够很好地工作。

资源版本化真正有价值的地方，主要体现在**存在多个资源生产者、多个消费者、渲染流程分支以及需要进行图优化的场景中**。

我们先不预设 B 一定比 A 好，逐个场景对比一下。

#### 一、首先理解什么是资源版本化

假设我们创建了一张纹理。

```rust
let color = cmd.create_texture(desc);
```

然后对它进行了三次绘制。

##### 方案 A：可变资源

```rust
render_opaque(cmd, color);
render_skybox(cmd, color);
render_transparent(cmd, color);
```

三个 Pass 操作的是同一个资源。

```text
             Color
               │
       ┌───────┼───────────┐
       │       │           │
       ▼       ▼           ▼
    Opaque   Skybox   Transparent
```

为了确定它们的执行顺序，我们除了知道谁在读取或写入 Color，还需要知道它们的先后关系。

通常可以通过录制顺序推导。

##### 方案 B：版本化资源

```rust
let color = render_opaque(cmd);
let color = render_skybox(cmd, color);
let color = render_transparent(cmd, color);
```

每次写入，产生一个新的逻辑版本。

```text
        Opaque
           │
           ▼
        Color v1
           │
           ▼
        Skybox
           │
           ▼
        Color v2
           │
           ▼
      Transparent
           │
           ▼
        Color v3
```

在图内部，可能通过类似这样的数据表示：

```rust
struct GraphTexture {
    id: TextureId,
    version: TextureVersion,
}
```

注意，这里的版本和我们之前 AssetSystem 中讨论的资产版本是两个完全不同的概念。

| 概念 | 含义 |
|---|---|
| Asset Version | 资产内容发生变化，例如重新导入一张 PNG |
| Graph Resource Version | 本次图构建中，某次写入产生的资源内容 |
| Physical Texture | 实际分配的 GPU 纹理 |

三个 Graph Resource Version 完全可以对应同一张 Physical Texture。

版本化主要是对**资源内容的变化过程进行建模**。

它和编译器中的 SSA（Static Single Assignment，静态单赋值）思想有些类似。

---

#### 二、场景一：普通的 Forward Rendering

这是最简单，也是游戏中非常常见的场景。

```text
Clear
  ↓
Opaque
  ↓
Skybox
  ↓
Transparent
  ↓
UI
  ↓
Present
```

所有 Pass 在同一张颜色纹理上进行绘制。

##### 方案 A

```rust
let color = cmd.create_texture(desc);

render_opaque(cmd, color);
render_skybox(cmd, color);
render_transparent(cmd, color);
render_ui(cmd, color);

cmd.present(color);
```

GraphicsGraph 依据录制顺序和附件的 Load、Store 等访问语义，建立依赖。

```text
Opaque
   ↓
Skybox
   ↓
Transparent
   ↓
UI
   ↓
Present
```

物理纹理分配：

```text
       Opaque    Skybox    Transparent    UI
          │         │           │         │
Texture A ██████████████████████████████████
```

只需要一张物理纹理。

##### 方案 B

```rust
let color = render_opaque(cmd);
let color = render_skybox(cmd, color);
let color = render_transparent(cmd, color);
let color = render_ui(cmd, color);

cmd.present(color);
```

GraphicsGraph 得到：

```text
Opaque → Color v1
            ↓
         Skybox → Color v2
                     ↓
                Transparent → Color v3
                                   ↓
                                  UI → Color v4
```

编译阶段发现：

- Color v1 在 Skybox 之后不再被使用。
- Color v2 在 Transparent 之后不再被使用。
- Color v3 在 UI 之后不再被使用。
- 后续绘制都允许通过附件 Load 保留原有内容。

因此可以复用同一张物理纹理。

| 逻辑资源 | 物理资源 |
|---|---|
| Color v1 | Texture A |
| Color v2 | Texture A |
| Color v3 | Texture A |
| Color v4 | Texture A |

###### 对比结果

| 项目 | A | B |
|---|---|---|
| 物理纹理数量 | 1 | 1 |
| 绘制结果 | 相同 | 相同 |
| API 简洁程度 | 较高 | 略多一些资源传递 |
| 内部图构建复杂度 | 较低 | 较高 |
| 依赖表达 | 访问方式与录制顺序 | 显式版本关系 |

**在这种简单的线性渲染流程中，版本化并没有明显的性能优势。**

如果整个引擎只需要处理这种流程，方案 A 完全足够。

---

#### 三、场景二：水面折射、玻璃折射

这个场景更能说明问题。

假设我们需要先绘制不透明物体，然后绘制水面。水面 Shader 需要采样已经绘制完成的场景颜色，通过 UV 偏移实现折射。

```text
Opaque
   │
   ▼
Scene Color
   │
   ├──► 水面 Shader 采样场景颜色
   │
   └──► 作为水面绘制的背景
             │
             ▼
       Scene With Water
```

我们需要保留水面绘制之前的场景颜色。

##### 方案 A：可变资源

很容易写出下面这样的代码。

```rust
let color = cmd.create_texture(desc);

render_opaque(cmd, color);

render_water(cmd, color, color);
```

其中：

```rust
fn render_water(
    cmd: &mut GraphicsCommand,
    scene_color: GraphTexture,
    output: GraphTexture,
) {
    cmd.render_pass("Water", |mut pass| {
        let background = pass.sample(scene_color);

        pass.color_attachment(output, Load);

        let mut cmd = pass.commands();

        cmd.set_texture(0, background);
        cmd.draw_renderers(water_queue);
    });
}
```

这里出现了一个问题。

我们希望在同一个 RenderPass 中：

- 采样 Color。
- 向 Color 写入新的颜色。

对于普通的 wgpu 渲染路径，同一个纹理子资源在同一个 RenderPass 中同时用作采样输入和可写颜色附件是不合法的。即使两条指令在代码中先后出现，也不能解决这个问题。相关限制可以参考 [WebGPU 的 Resource Usages 与 Usage Scope 规范](https://www.w3.org/TR/webgpu/#resource-usages)。

因此常见的解决方式是手动复制一份。

```rust
let color = cmd.create_texture(desc);

render_opaque(cmd, color);

let opaque_copy = cmd.create_texture(desc);

cmd.copy_texture(color, opaque_copy);

render_water(cmd, opaque_copy, color);
```

执行过程：

```text
                     ┌───────────────────┐
                     │                   ▼
Opaque ──► Color A ──┼──► Copy ──► Color B
                     │                   │
                     │                   │ Sample
                     │ Load              │
                     ▼                   ▼
                          Water Pass
                              │
                              ▼
                           Color A
```

这里开发者需要主动处理物理资源冲突。

当然，方案 A 也可以在内部实现自动复制机制，只是需要进一步定义同一个可变资源在不同访问方式下的内容语义。

##### 方案 B：版本化资源

```rust
let opaque_color = render_opaque(cmd);

let water_color = render_water(
    cmd,
    opaque_color,
);
```

在 Water Pass 内部，我们可以表达：

```rust
let background = pass.sample(opaque_color);

let water_color =
    pass.color_attachment(opaque_color, Load);
```

逻辑关系：

```text
              Color v1
                │  │
         Sample │  │ Load
                │  │
                ▼  ▼
              Water
                │
                ▼
              Color v2
```

GraphicsGraph 可以发现：

- Color v1 对应的内容需要被 Shader 采样。
- Color v2 需要在保留 Color v1 内容的基础上绘制。
- 两者在 Water Pass 执行期间必须同时有效。
- 两者不能直接映射到相同的纹理子资源。

因此编译器可以生成这样的执行计划：

```text
Opaque
   │
   ▼
Texture A ────────────────┐
   │                      │
   ▼                      │ Sample
Copy A → B                │
   │                      │
   ▼                      ▼
Texture B ─────────► Water Pass
   Load                   │
                          ▼
                       Texture B
```

最终：

| 逻辑资源 | 物理资源 |
|---|---|
| Color v1 | Texture A |
| Color v2 | Texture B |

这里还有一个值得注意的地方。

**版本化不会消除这次复制所需的 GPU 成本。**

它可以让编译器知道什么时候必须保留旧内容，并有机会自动生成复制操作。

是否要让 KairosEngine 自动插入这类 CopyPass，可以单独讨论。我甚至倾向于第一版要求开发者显式表达复制，避免隐藏昂贵的 GPU 操作。

---

#### 四、场景三：编辑器需要查看中间渲染结果

我觉得这个例子特别适合我们正在开发的 KairosEngine。

假设未来我们做了一个类似 Frame Debugger 的功能，能够在编辑器中查看：

- 纯不透明物体的渲染结果。
- 加入透明物体后的渲染结果。
- 后处理之前的 HDR 画面。
- 后处理之后的最终画面。

正常渲染流程如下：

```text
Opaque
   ↓
Transparent
   ↓
PostProcess
   ↓
Present
```

现在编辑器想额外预览一次 Opaque 的结果。

##### 方案 A

正常代码：

```rust
let color = cmd.create_texture(desc);

render_opaque(cmd, color);
render_transparent(cmd, color);

let final_color = post_process(cmd, color);

cmd.present(final_color);
```

如果在后面直接追加：

```rust
debug_view.show(color);
```

得到的是已经绘制了透明物体的结果。

因为原始的不透明画面已经被覆盖了。

要保留它，需要修改原本的渲染流程。

```rust
render_opaque(cmd, color);

if debug.show_opaque {
    let snapshot = cmd.create_texture(desc);

    cmd.copy_texture(color, snapshot);

    debug_view.show(snapshot);
}

render_transparent(cmd, color);
```

这意味着调试功能需要在正确的阶段插入代码。

可以通过 Hook、事件或专门的调试接口解决，但这些机制都要处理资源即将被覆盖的问题。

##### 方案 B

```rust
let opaque = render_opaque(cmd);

let transparent = render_transparent(cmd, opaque);

let final_color = post_process(cmd, transparent);

cmd.present(final_color);

if debug.show_opaque {
    debug_view.show(opaque);
}
```

现在即使在整个管线组织完成之后，我们仍然能准确引用 `opaque` 对应的资源内容。

```text
                Opaque
                   │
                   ▼
                Color v1 ──────────────┐
                   │                   │
                   ▼                   │
              Transparent              │
                   │                   │
                   ▼                   │
                Color v2               │
                   │                   │
                   ▼                   │
              PostProcess              │
                   │                   │
                   ▼                   ▼
                FinalColor        Debug Preview
                   │                   │
                   └─────────┬─────────┘
                             ▼
                            egui
```

GraphicsGraph 编译时会发现 Color v1 还有额外的消费者。

因此不能直接让 Transparent 无条件覆盖它。

编译器可以根据实际情况选择：

1. 提前执行 Debug Preview，将需要的内容输出到独立预览纹理。
2. 在覆盖之前复制 Color v1。
3. 使用另一张物理纹理生成 Color v2，并根据 Load 语义保留原有内容。

当然，这要求我们定义版本化资源具有保留旧内容的语义，并实现相应的编译能力。仅增加一个 `version` 字段还做不到这些。

###### 这个场景的核心价值

我认为这里是方案 B 非常值得考虑的地方。

**其他渲染功能可以引用一个特定阶段的渲染结果，无需提前决定如何保留它的物理存储。**

这对于以下功能都很有帮助：

- Frame Debugger。
- 编辑器中间结果预览。
- 截图。
- 多个后处理分支。
- 自定义渲染插件。
- 渲染结果录制。
- 特殊材质读取指定阶段的场景颜色。

---

#### 五、场景四：后处理链与 Ping-Pong Texture

这个场景相信你在游戏开发中应该非常熟悉。

假设我们有四个全屏后处理效果，为了方便讨论，假设它们的分辨率、格式、采样数都相同。

```text
Scene Color
     ↓
Color Grading
     ↓
Vignette
     ↓
Chromatic Aberration
     ↓
FXAA
     ↓
Final Color
```

每一个 Pass 都会读取上一张纹理，然后写入一张新的纹理。

##### 方案 A：手动 Ping-Pong

```rust
let a = cmd.create_texture(desc);
let b = cmd.create_texture(desc);

render_scene(cmd, a);

color_grading(cmd, a, b);
vignette(cmd, b, a);
chromatic_aberration(cmd, a, b);
fxaa(cmd, b, a);

cmd.present(a);
```

实际执行：

```text
           Texture A       Texture B

Scene          W
               │
Grading        R ────────────► W
                              │
Vignette       W ◄──────────── R
               │
Aberration     R ────────────► W
                              │
FXAA           W ◄──────────── R
               │
Present        R
```

只需要两张物理纹理，使用效率很好。

但如果我们允许动态开启和关闭后处理功能：

```rust
if settings.grading { ... }
if settings.vignette { ... }
if settings.aberration { ... }
if settings.fxaa { ... }
```

就需要维护当前输入、输出纹理，以及什么时候交换它们。

```rust
let mut src = a;
let mut dst = b;

if settings.grading {
    color_grading(cmd, src, dst);
    swap(&mut src, &mut dst);
}

if settings.vignette {
    vignette(cmd, src, dst);
    swap(&mut src, &mut dst);
}
```

可以封装成通用的 `PingPongTexture`，这也是一种很实用的方案。

##### 方案 B：只描述逻辑数据流

```rust
let mut color = render_scene(cmd);

if settings.grading {
    color = color_grading(cmd, color);
}

if settings.vignette {
    color = vignette(cmd, color);
}

if settings.aberration {
    color = chromatic_aberration(cmd, color);
}

if settings.fxaa {
    color = fxaa(cmd, color);
}

cmd.present(color);
```

每个 Pass 只需要描述自己的输入输出。

```text
Scene       → Color v1
Grading     → Color v2
Vignette    → Color v3
Aberration  → Color v4
FXAA        → Color v5
```

GraphicsGraph 分析生命周期：

| 资源 | 产生位置 | 最后使用位置 | 物理纹理 |
|---|---|---|---|
| Color v1 | Scene | Grading | A |
| Color v2 | Grading | Vignette | B |
| Color v3 | Vignette | Aberration | A |
| Color v4 | Aberration | FXAA | B |
| Color v5 | FXAA | Present | A |

最终自动得到和手动 Ping-Pong 一样的结果。

```text
                     Pass

             Scene  Grade  Vignette  Aberration  FXAA  Present
               0      1       2          3         4      5

Color v1       ████████
Color v2              █████████
Color v3                      ████████████
Color v4                                 ██████████
Color v5                                           ███████

物理纹理 A      ├─ v1 ─┤       ├── v3 ───┤         ├─ v5 ─┤
物理纹理 B             ├─ v2 ──┤          ├─ v4 ───┤
```

这里我也要特别指出一点：

**自动 Ping-Pong 并不是版本化资源独有的能力。**

即使采用方案 A，只要每个后处理 Pass 创建独立的虚拟纹理，GraphicsGraph 同样可以通过生命周期分析实现这个优化。

例如：

```rust
let a = cmd.create_texture(desc);
let b = cmd.create_texture(desc);
let c = cmd.create_texture(desc);
let d = cmd.create_texture(desc);
```

四张虚拟纹理也完全可以只映射到两张物理纹理。

因此，这个场景主要证明的是**虚拟资源 + 生命周期分析的价值**，而非必须采用资源版本化。

这一点对于我们后面做架构决策非常重要。

---

#### 六、场景五：无用 Pass 裁剪

假设我们有这样的渲染流程：

```rust
let color = cmd.create_texture(desc);

render_skybox(cmd, color);
render_debug_background(cmd, color);

cmd.present(color);
```

其中：

- Skybox 绘制整张背景。
- DebugBackground 使用 Clear，并完全覆盖背景。
- 没有其他地方使用 Skybox 的结果。
- Skybox 没有其他外部副作用。

实际上 Skybox 是可以被裁剪掉的。

##### 方案 A

如果我们只根据两个 Pass 都写入 Color 来建立依赖：

```text
Skybox
   ↓
DebugBackground
   ↓
Present
```

那么从 Present 向上遍历时，会认为 Skybox 也是必须执行的。

要正确裁剪，图编译器需要理解：

```text
DebugBackground
    Write: Color
    Load: Clear
    不依赖此前的 Color 内容
```

从而切断对 Skybox 的内容依赖，同时正确处理仍然存在的资源访问冲突。

##### 方案 B

```text
Skybox ──────────► Color v1


DebugBackground ─► Color v2 ─► Present
```

因为 DebugBackground 使用 Clear，不需要读取 Color v1，所以两者之间不存在内容依赖。

从最终输出向上追踪：

```text
Present
   ↑
Color v2
   ↑
DebugBackground
```

Skybox 自然会被裁剪。

###### 两种方案的区别

方案 A 经过足够完善的依赖分析，同样可以得到正确结果。

但在内部分析过程中，它实际上也需要追踪：

- 哪一次写入产生了当前内容。
- 哪些读取操作消费了这次写入。
- 哪次写入覆盖了之前的内容。
- 哪次写入需要保留之前的内容。

这些信息已经非常接近资源版本化的内部模型了。

---

#### 七、GraphicsGraph 如何判断哪些版本可以复用同一张物理纹理？

这是整个问题中最核心的部分。

首先，我认为需要将两种资源复用区分开。

##### 7.1 第一种：原地更新（In-Place Update）

例如：

```text
Opaque → Color v1 → Transparent → Color v2
```

Transparent 使用 Color v1 的已有内容作为附件，在上面继续绘制。

这两个版本可以直接使用同一张物理纹理。

```text
Texture A

┌────────────────┬────────────────────┐
│    Color v1    │      Color v2      │
│    Opaque      │    Transparent     │
└────────────────┴────────────────────┘
```

##### 7.2 第二种：生命周期复用（Resource Reuse）

例如 SSAO 和 Bloom。

假设它们恰好需要相同规格的临时纹理，而且 SSAO 的结果在 Bloom 开始之前已经不再使用。

```text
            Depth   SSAO   Lighting   Bloom   Composite
                       │       │
AO Texture             █████████
Bloom Texture                          █████████
```

这两张纹理甚至没有任何版本关系，但可以使用同一个物理纹理。

```text
Texture A

┌───────────────┐       ┌──────────────┐
│      AO       │       │    Bloom     │
└───────────────┘       └──────────────┘
```

前者需要证明覆盖旧内容是安全的。

后者需要证明两个资源的有效使用时间没有冲突。

两者是不同的优化。

---

#### 八、图编译阶段的具体算法

假设我们已经完成建图和无用 Pass 裁剪。

接下来可以分成以下几个步骤。

##### Step 1：建立资源生产与消费关系

例如：

```rust
struct ResourceVersion {
    resource: TextureId,

    producer: PassId,

    consumers: Vec<PassId>,

    previous: Option<TextureVersion>,

    descriptor: TextureDesc,
}
```

实际实现还可以为导入资源单独表达其初始来源。

以这个场景为例：

```text
P0: DepthPrePass
P1: SSAO
P2: Opaque
P3: Transparent
P4: Bloom
P5: Tonemapping
P6: Present
```

建立资源使用表：

| 资源 | Producer | Consumers |
|---|---|---|
| Depth v1 | P0 | P1、P2、P3 |
| AO v1 | P1 | P2 |
| Color v1 | P2 | P3 |
| Color v2 | P3 | P4 |
| Color v3 | P4 | P5 |
| Color v4 | P5 | P6 |

##### Step 2：确定执行顺序

经过拓扑排序和必要的调度决策，得到最终执行计划。

```text
P0 → P1 → P2 → P3 → P4 → P5 → P6
```

这里必须使用实际的执行顺序，不能简单依赖原始录制顺序。

##### Step 3：计算资源生命周期

对于简单的单队列顺序执行模型：

```rust
struct ResourceLifetime {
    first_use: PassIndex,
    last_use: PassIndex,
}
```

通常可以通过生产者和最后一个消费者计算得到。

```text
资源                P0   P1   P2   P3   P4   P5   P6

Depth v1            ██████████████████
AO v1                    ████████
Color v1                      ████████
Color v2                           ████████
Color v3                                ████████
Color v4                                     ████████
```

如果两个独立资源满足：

```rust
a.last_use < b.first_use
```

说明 A 已经结束使用，B 才开始使用。

这时它们具有复用的可能性。

为什么这里是 `<`，不是 `<=`？

因为假设：

```text
A.last_use  = P3
B.first_use = P3
```

那么 P3 可能需要同时读取 A 并写入 B。

对于普通全屏后处理，这两张纹理就不能复用同一个子资源。

不过，原地附件更新属于需要单独分析的特殊情况。

##### Step 4：检查物理资源兼容性

生命周期不冲突只是条件之一。

还需要检查纹理描述是否兼容。

| 属性 | 考虑内容 |
|---|---|
| Width / Height | 尺寸是否匹配 |
| Format | 纹理格式是否兼容 |
| Dimension | 2D、3D 等 |
| Mip Levels | Mipmap 数量 |
| Array Layers | 数组层数 |
| Sample Count | MSAA 采样数 |
| Usage | 是否满足所有使用方式 |
| View Formats | 是否允许需要的视图格式 |
| 资源所有权 | 是否允许被图复用 |
| 外部持有情况 | 是否已导出、跨帧使用或仍被 GPU 使用 |

第一版我建议采取比较保守的方式。

例如仅复用规格完全一致、访问能力满足要求的临时纹理。

```rust
fn can_reuse(
    physical: &PhysicalTexture,
    required: &TextureDesc,
) -> bool {
    physical.size == required.size
        && physical.format == required.format
        && physical.dimension == required.dimension
        && physical.mip_count == required.mip_count
        && physical.sample_count == required.sample_count
        && physical.usage.contains(required.usage)
}
```

以上是简化示意，实际还需要补齐层数、视图格式等约束。

没有必要在第一版就尝试各种复杂的跨格式内存别名优化。

并且基于目前的 wgpu 后端，我更建议先实现**同一 GPU Texture 对象的安全复用**。不同 GPU Texture 对底层内存的显式别名属于另一层能力。

##### Step 5：分配物理纹理

可以采用类似线性扫描寄存器分配的方式。

首先按照资源的首次使用时间排序。

```text
待分配资源：

A [0, 2]
B [1, 3]
C [3, 5]
D [4, 6]
E [6, 7]
```

假设规格全部相同。

逐一分配：

| 资源 | 生命周期 | 分配结果 | 原因 |
|---|---|---|---|
| A | 0～2 | Texture 0 | 新建 |
| B | 1～3 | Texture 1 | A 仍在使用 |
| C | 3～5 | Texture 0 | A 已结束 |
| D | 4～6 | Texture 1 | B 已结束 |
| E | 6～7 | Texture 0 | C 已结束 |

最终：

```text
             0   1   2   3   4   5   6   7

Texture 0    [── A ──]   [── C ──]   [─ E ─]

Texture 1        [── B ──]   [── D ──]
```

五张逻辑纹理只需要两张物理纹理。

简化算法可以是：

```rust
for resource in resources_by_first_use {
    release_expired_resources(resource.first_use);

    let physical = pool
        .find_compatible(resource.descriptor)
        .unwrap_or_else(|| allocate(resource.descriptor));

    mapping.insert(resource.id, physical);

    active.push(physical, resource.last_use);
}
```

对于单队列顺序执行的第一版实现，我认为这已经相当有实用价值。

如果未来支持真正的多 GPU 队列并行，就需要进一步分析任务之间的同步关系。两个 Pass 在拓扑序上有先后，不意味着它们在 GPU 上一定不会重叠执行。

---

#### 九、版本之间的原地复用如何判断？

这是版本化模型比普通生命周期分配多出来的一部分。

假设有：

```text
Color v1 → Pass B → Color v2
```

GraphicsGraph 应该在什么情况下允许 v1 和 v2 使用同一个物理纹理？

我认为至少需要满足以下条件。

###### 条件一：资源描述兼容

显然不能将一个 1920×1080 的 RGBA16Float 资源直接变成一个 960×540 的 R8 资源，然后继续使用完全相同的纹理对象。

###### 条件二：旧版本不存在尚未完成的其他读取

例如：

```text
           Color v1
            │    │
            │    └──────────► Debug View
            ▼
       Transparent
            │
            ▼
         Color v2
```

如果 Debug View 需要在 Transparent 之后读取旧内容，就不能直接覆盖它。

但是，如果 Graph 可以将 Debug View 的消费任务调度到 Transparent 之前，并且无需长期保留原始纹理，仍可能实现原地更新。

这也是图调度与资源分配存在关联的原因。

###### 条件三：当前 Pass 的访问方式允许原地更新

例如下面几种情况。

| 旧版本访问 | 新版本访问 | 能否直接原地复用 |
|---|---|---|
| 颜色附件 Load | 颜色附件写入 | 可以 |
| 深度附件 Load | 深度附件写入 | 可以 |
| 不需要旧内容 | Clear 后重新绘制 | 可以，前提是旧版本已结束使用 |
| Shader 采样 | 同一子资源作为可写颜色附件 | 不可以 |
| Shader 采样 | 同一子资源作为可写 Storage | 通常不可以直接这样混用 |
| Storage ReadWrite | 显式支持的原地算法 | 需要单独验证访问与算法安全性 |

###### 条件四：没有外部持有约束

例如上一个版本已经交给：

- 编辑器预览。
- 异步截图任务。
- 下一帧的历史资源。
- 外部渲染模块。

那么需要根据这些消费者的实际完成时机决定是否允许覆盖。

因此可以将原地更新的判断概括成：

```rust
fn can_update_in_place(
    previous: ResourceVersion,
    next: ResourceVersion,
    pass: PassId,
) -> bool {
    descriptors_are_compatible(previous, next)
        && no_remaining_readers(previous, pass)
        && access_allows_in_place(pass)
        && ownership_allows_overwrite(previous)
}
```

注意，这里对 `no_remaining_readers` 的判断排除了当前 Pass 合法的附件 Load 等读取。

---

#### 十、资源版本化也有明显的代价

说了这么多优点，我也想认真分析一下它的缺点。

##### 10.1 增加 API 的资源传递成本

原来可能只需要：

```rust
render_opaque(cmd, color, depth);
render_skybox(cmd, color, depth);
render_transparent(cmd, color, depth);
```

现在可能变成：

```rust
let (color, depth) = render_opaque(cmd, color, depth);

let (color, depth) = render_skybox(cmd, color, depth);

let (color, depth) = render_transparent(cmd, color, depth);
```

如果未来做 Deferred Rendering，同时操作多个 GBuffer、Depth、Stencil、Velocity 等资源，就会更加明显。

可以通过结构体缓解：

```rust
struct ForwardTargets {
    color: GraphTexture,
    depth: GraphTexture,
}
```

```rust
let targets = render_opaque(cmd, targets);
let targets = render_skybox(cmd, targets);
let targets = render_transparent(cmd, targets);
```

但确实增加了一部分心智负担。

##### 10.2 容易意外保留旧版本

例如：

```rust
let color = render_opaque(cmd);

let transparent = render_transparent(cmd, color);

let final_color = post_process(cmd, color);
```

开发者本来想把 `transparent` 传给后处理，却误用了 `color`。

这段代码从版本化语义上完全合法。

甚至可能导致 Transparent 被裁剪，或产生额外的纹理保留和复制。

因此即使有 Rust 类型系统，这类逻辑错误也无法完全避免。

##### 10.3 增加图编译复杂度

需要处理：

- 版本的生产者和消费者。
- 版本分支。
- 原地写入。
- 旧版本保留。
- 必要时的额外复制。
- 资源导入和导出。
- 多个并行录制的 GraphicsCommand 如何产生版本。
- 资源是否具有唯一的更新链。

##### 10.4 隐式复制可能带来不可预期的性能成本

这一点尤其值得结合你提到的移动端场景考虑。

假设一张纹理为 1920×1080，RGBA16Float。

单张纹理的原始像素数据大小为：

```text
1920 × 1080 × 8 Bytes ≈ 15.82 MiB
```

如果由于保留了某个旧版本，引擎自动插入了一次全屏复制，那么每帧从逻辑数据量上看，就会额外产生约 15.82 MiB 读取和 15.82 MiB 写入。

实际 GPU 带宽消耗还会受到硬件缓存、压缩等因素影响。

如果开发者只是多引用了一次旧版本，却触发了如此昂贵的操作，这种隐式行为就需要认真对待。

---

#### 十一、我现在认为还有一个更适合 KairosEngine 的方案 C

经过上面的分析，我觉得我们不一定需要在 A 和 B 中直接二选一。

可以考虑：

**对外使用可变资源的编程方式，对内进行资源版本化分析，同时提供显式保留旧内容的能力。**

##### 11.1 普通使用方式

```rust
let color = cmd.create_texture(desc);
let depth = cmd.create_texture(depth_desc);

render_opaque(cmd, color, depth);
render_skybox(cmd, color, depth);
render_transparent(cmd, color, depth);

cmd.present(color);
```

开发者使用起来和普通 CommandBuffer 一样。

但是在 GraphicsGraph 内部，每次写入都会产生新的逻辑版本。

```text
Opaque
    Color v0 → v1
    Depth v0 → v1

Skybox
    Color v1 → v2
    Depth v1 Read

Transparent
    Color v2 → v3
    Depth v1 Read
```

这样 GraphicsGraph 依然能够进行完整的依赖分析和无用 Pass 裁剪。

##### 11.2 需要保留中间结果时显式声明

例如编辑器调试：

```rust
render_opaque(cmd, color, depth);

let opaque_snapshot = cmd.snapshot(color);

render_transparent(cmd, color, depth);

debug_view.show(opaque_snapshot);
```

这里的 `snapshot()` 可以定义为保留当前内容的请求。

它不一定立即复制物理纹理。

GraphicsGraph 可以在编译阶段决定：

- 是否确实有消费者。
- 是否可以提前消费该结果。
- 是否需要额外物理纹理。
- 是否需要执行一次复制。

如果我们希望对昂贵操作拥有更明确的控制，也可以直接提供：

```rust
cmd.copy_texture(color, snapshot);
```

并要求第一版显式复制。

##### 11.3 后处理仍然使用独立的虚拟资源

```rust
let color = render_scene(cmd);

let color = bloom(cmd, color);
let color = tone_mapping(cmd, color);
let color = fxaa(cmd, color);

cmd.present(color);
```

每个后处理函数根据自己的需要创建输出纹理。

```rust
fn fxaa(
    cmd: &mut GraphicsCommand,
    input: GraphTexture,
) -> GraphTexture {
    let output = cmd.create_texture(input.desc());

    cmd.render_pass("FXAA", |mut pass| {
        let input = pass.sample(input);

        pass.color_attachment(output, Clear);

        let mut cmd = pass.commands();

        cmd.set_texture(0, input);
        cmd.draw_fullscreen(fxaa_material);
    });

    output
}
```

通过普通虚拟资源的生命周期分析实现自动 Ping-Pong。

这样大部分场景不需要开发者理解资源版本。

不过，这种设计需要明确一个约束：当多个 GraphicsCommand 独立录制并访问同一个可变资源时，必须在合并阶段指定它们的相对顺序，或者通过显式的输入输出句柄表达内容依赖。编译器无法从两个互相独立的写入中猜出用户的意图。

---

#### 十二、三种方案的最终对比

| 能力 | A 可变资源 | B 显式版本化 | C 内部版本化 |
|---|---|---|---|
| CommandBuffer 使用体验 | 很好 | 较好 | 很好 |
| 线性渲染流程 | 简单 | 需要传递版本 | 简单 |
| 特定阶段结果引用 | 需要额外机制 | 天然支持 | 显式快照 |
| 无用 Pass 裁剪 | 需要完善访问分析 | 自然 | 自然 |
| 临时纹理复用 | 支持 | 支持 | 支持 |
| 自动 Ping-Pong | 支持 | 支持 | 支持 |
| 渲染分支表达 | 较弱 | 强 | 较强 |
| 并行录制依赖表达 | 需要明确顺序 | 相对清晰 | 需要明确顺序 |
| 隐式复制风险 | 较低 | 取决于实现策略 | 可集中在快照操作 |
| 使用者心智负担 | 低 | 较高 | 低 |
| 图编译器复杂度 | 较低至中等 | 高 | 中等至高 |

---

#### 十三、我的建议

结合目前 KairosEngine 的设计目标，我更倾向于 **C：对外可变资源，对内版本化分析**。

主要有以下几个原因：

1. 我们已经确定采用 B2 的 CommandBuffer 式录制方式。
2. 大多数游戏渲染流程中，都存在大量在同一附件上连续绘制的操作。
3. 虚拟资源与生命周期分析已经能够解决大部分临时纹理复用问题。
4. 用户不需要为了图编译器的内部优化而在所有 Pass 之间手动传递资源版本。
5. 需要保留中间结果时，可以通过显式操作表达意图。
6. 能够让昂贵的复制行为更容易被开发者发现和控制。

不过，我对方案 B 仍然保留兴趣，尤其是它在渲染插件组合、独立建图和多分支渲染流程方面的表达能力。

**最关键的一点是，资源版本化、虚拟资源、物理资源复用是三个可以独立选择的设计维度。**

我们完全可以：

- 对外不提供版本化 API。
- 对内使用版本化的数据流分析。
- 完整支持虚拟资源及物理纹理复用。

这三件事并不冲突。

---

我想先听听你对这三个方案的看法。

另外，在你理解了资源版本化之后，我觉得我们接下来还值得专门讨论一个问题：

**GraphicsGraph 是否应该有权自动插入用户没有显式录制的 GPU 操作？**

例如：

- 自动复制纹理以保留旧版本。
- 自动进行 MSAA Resolve。
- 自动生成 Mipmap。
- 自动进行格式转换。
- 自动插入 Buffer Copy。

这会涉及 GraphicsGraph 的设计哲学——它究竟应该具备多大程度的自动化能力，以及我们希望开发者对最终 GPU 执行成本拥有多强的控制能力。

<a id="turn-24"></a>

### 第 24 轮　暂选内部版本化，禁止隐式 GPU 操作

**用户**

1. C
2. 我觉得GraphicsGraph不应该自动插入用户没有显式录制的GPU操作，尤其是Copy这种开销比较大的操作，应该由管线开发者自己控制。

**助手**

那我们可以确定这两个设计原则了：

- **资源模型采用 C，对外可变资源，对内版本化分析。**
- **GraphicsGraph 不自动插入开发者没有显式录制的 GPU 操作。**

我认为第二点尤其重要，它实际上确定了 GraphicsGraph 的职责边界，也会影响我们后续很多接口的设计。

#### 一、GraphicsGraph 的职责边界

我建议将 GraphicsGraph 定位为一个具有资源分析和优化能力的渲染任务编译器。

管线开发者决定需要执行哪些渲染操作，GraphicsGraph 在保证渲染语义的前提下，决定如何高效执行这些操作。

具体来说：

| 操作 | GraphicsGraph 是否自动处理 |
|---|---|
| Pass 依赖分析 | ✅ |
| 拓扑排序 | ✅ |
| 无用 Pass 裁剪 | ✅ |
| 兼容的 RenderPass 合并 | ✅ |
| 临时资源生命周期分析 | ✅ |
| 物理纹理复用 | ✅ |
| 资源访问冲突检测 | ✅ |
| 必要的底层资源状态转换与同步 | ✅ |
| 自动插入 CopyTexture | ❌ |
| 自动插入 CopyBuffer | ❌ |
| 自动插入 Blit | ❌ |
| 自动生成 Mipmap | ❌ |
| 自动插入 MSAA Resolve | ❌ |
| 自动插入格式转换 | ❌ |
| 自动插入 DepthPrePass | ❌ |
| 自动插入其他渲染算法 | ❌ |

其中底层 API 为正确执行所必需的同步、资源状态管理等，仍由执行层和 wgpu 处理。

另外，像 MSAA Resolve 这样的操作也可以通过显式声明 Resolve Target 来表达，不一定需要单独提供一条 Resolve 指令。

```rust
pass.color_attachment(msaa_color, Clear)
    .resolve_to(resolved_color);
```

开发者明确表达了 Resolve 的意图，GraphicsGraph 就可以据此分析和执行。

---

#### 二、这也简化了之前讨论的资源版本化设计

上一轮提出的 `snapshot()` 接口，我现在建议直接取消。

例如：

```rust
let snapshot = cmd.snapshot(color);
```

这个接口的问题是使用者很难从调用本身判断最终的 GPU 开销。

我们可以提供更直接的方式。

```rust
let snapshot = cmd.create_texture(color.desc());

cmd.copy_texture(color, snapshot);
```

或者提供一个语义明确的便捷接口。

```rust
let snapshot = cmd.copy_texture_to_new(color);
```

它内部等价于创建目标纹理并录制一条复制指令。

这样用户看到代码就知道这里存在 GPU Copy。

##### 2.1 普通渲染流程

```rust
let color = cmd.create_texture(color_desc);
let depth = cmd.create_texture(depth_desc);

render_opaque(cmd, color, depth);
render_skybox(cmd, color, depth);
render_transparent(cmd, color, depth);

cmd.present(color);
```

开发者始终使用同一个逻辑资源。

GraphicsGraph 内部记录：

```text
                    Color          Depth

Opaque              v0 → v1        v0 → v1
Skybox              v1 → v2        Read v1
Transparent         v2 → v3        Read v1
Present             Read v3
```

这里的版本只用于图编译分析，不需要对外暴露。

##### 2.2 水面折射

```rust
let color = cmd.create_texture(color_desc);
let depth = cmd.create_texture(depth_desc);

render_opaque(cmd, color, depth);

let opaque_color = cmd.create_texture(color_desc);

cmd.copy_texture(color, opaque_color);

render_water(cmd, color, depth, opaque_color);

render_transparent(cmd, color, depth);
```

GraphicsGraph 负责验证：

- `opaque_color` 在采样之前已经有有效内容。
- Copy 的源和目标是否兼容。
- Water 是否在 Copy 完成之后执行。
- `opaque_color` 在最后一次使用后是否可以被复用。

至于有没有必要执行这次 Copy、是否可以降低复制分辨率、是否可以换一种水面算法，由管线开发者决定。

##### 2.3 非法的资源访问

假设开发者直接这样写：

```rust
cmd.render_pass("Water", |mut pass| {
    let background = pass.sample(color);

    pass.color_attachment(color, Load);

    let mut cmd = pass.commands();

    cmd.set_texture(0, background);
    cmd.draw_renderers(water_queue);
});
```

对于同一个纹理子资源，这存在采样与可写附件的访问冲突。

GraphicsGraph 应该在编译阶段直接报告错误。

```text
GraphicsGraph Compilation Error

Pass: Water
Resource: SceneColor

Conflicting resource accesses:
    SampledTexture
    ColorAttachmentWrite

The same texture subresource cannot be sampled
and written as a color attachment in this pass.

Consider using a separate input texture
and explicitly recording a CopyTexture operation.
```

不应该偷偷帮开发者复制一张纹理，也不应该等到底层 wgpu 执行时才发现这个问题。

---

#### 三、内部版本化也可以做得更加轻量

既然我们已经决定不对外提供任意历史版本的访问能力，那么 GraphicsGraph 内部甚至不需要实现上一轮讨论的完整版本保留机制。

我们只需要追踪每次写入产生的内容及其消费者。

例如，对外提供：

```rust
pub struct GraphTexture {
    id: TextureId,
}
```

内部维护：

```rust
struct TextureState {
    current_version: TextureVersionId,
}
```

```rust
struct TextureVersion {
    producer: Option<PassId>,
    readers: Vec<PassId>,
}
```

当执行图构建分析时，可以根据访问类型更新这些信息。

这里还有一个非常重要的细节，我想提前展开讨论。

##### 3.1 资源访问存在三种基本依赖

假设有以下操作：

```text
Pass A    Write Color
Pass B    Read  Color
Pass C    Write Color
```

我们需要处理三种依赖关系。

| 依赖 | 全称 | 示例 |
|---|---|---|
| RAW | Read After Write | B 需要读取 A 写入的结果 |
| WAR | Write After Read | C 不能在 B 读取完成之前覆盖内容 |
| WAW | Write After Write | A 和 C 对同一存储的写入需要正确排序 |

例如：

```text
A: Write Color v1
          │
          ▼
B: Read Color v1
          │
          ▼
C: Write Color v2
```

如果 B 需要读取 A 的结果，C 就不能提前覆盖 Color。

内部版本信息能够帮助我们区分哪些读取依赖于哪一次写入。

##### 3.2 内容依赖和执行顺序依赖需要分开

这也是我认为当前 GraphicsGraph 重构时必须解决的问题之一。

假设：

```text
Pass A    Clear + Draw Color
Pass B    Clear + Draw Color
Pass C    Present Color
```

因为 B 完全清除了之前的内容，所以如果 A 没有其他消费者和外部副作用，A 是可以被裁剪的。

虽然 A 和 B 都写入了同一个资源，但 B 并不需要 A 产生的内容。

因此，如果我们简单地建立：

```text
A → B → C
```

然后从 C 反向遍历进行裁剪，就会错误地保留 A。

更加合理的内部分析应该区分：

```text
内容依赖：

A ──► Color v1

B ──► Color v2 ──► C
```

以及存储访问带来的执行顺序约束。

**内容依赖决定哪些任务必须保留，资源访问冲突决定保留下来的任务如何安全执行。**

两者不应该简单地通过同一种无语义的边来表达。

这也说明即使对外采用可变资源的设计，对内进行版本化分析仍然是有价值的。

---

#### 四、这些决定会影响我们之前讨论的 SSAO 扩展机制

还记得最开始讨论的例子：

假设 Forward Pipeline 本身没有生成法线纹理，但是用户安装了一个 SSAO 渲染功能，需要 Depth 和 Normal。

我们当时讨论过三种方案：

1. 管线开发者显式增加 DepthNormal PrePass。
2. 渲染功能声明需求，管线根据需求组织 Pass。
3. GraphicsGraph 自动寻找资源生产者并构建所需 Pass。

按照现在确定的原则，我认为可以排除第三种。

但第二种仍然可以保留。

例如：

```rust
fn render_forward(
    cmd: &mut GraphicsCommand,
    context: &RenderContext,
    settings: &ForwardSettings,
) {
    let requirements = collect_requirements(context);

    let depth = render_depth(cmd, context);

    let normals = if requirements.needs_normals() {
        Some(render_normals(cmd, context))
    } else {
        None
    };

    // ...
}
```

此时是 ForwardPipeline 根据自身定义的策略，显式录制了 Normal Pass。

GraphicsGraph 无需理解 SSAO 是什么，也无需知道 Normal Texture 应该怎样生成。

这就形成了非常清晰的职责划分。

| 层次 | 决策内容 |
|---|---|
| Render Feature | 我需要哪些渲染数据 |
| RenderPipeline | 如何满足这些需求，组织哪些渲染任务 |
| GraphicsCommand | 如何描述这些任务及资源访问 |
| GraphicsGraph | 如何分析、验证、优化这些任务 |
| Graphics Execution | 如何将任务编码并提交给 GPU |

---

#### 五、目前 GraphicsGraph 的整体设计

我觉得经过这几轮讨论，我们已经可以初步画出 GraphicsGraph 内部的编译流程了。

```text
┌──────────────────────────────────────────────┐
│               GraphicsCommand                │
│                                              │
│    Virtual Resources                         │
│    Render / Compute / Copy Pass               │
│    Resource Access Declarations              │
│    Recorded Instructions                     │
└──────────────────────┬───────────────────────┘
                       │
                       ▼
┌──────────────────────────────────────────────┐
│             1. Graph Construction            │
│                                              │
│    合并多个 GraphicsCommand                   │
│    解析资源身份                               │
│    建立内部资源版本                           │
│    建立生产者与消费者关系                       │
└──────────────────────┬───────────────────────┘
                       ▼
┌──────────────────────────────────────────────┐
│                2. Validation                 │
│                                              │
│    资源初始化检查                             │
│    访问冲突检查                               │
│    格式与采样数兼容性检查                      │
│    循环依赖检测                               │
└──────────────────────┬───────────────────────┘
                       ▼
┌──────────────────────────────────────────────┐
│                3. Pass Culling               │
│                                              │
│    确定最终输出及外部副作用                     │
│    根据内容依赖反向遍历                        │
│    移除无用 Pass 与资源                        │
└──────────────────────┬───────────────────────┘
                       ▼
┌──────────────────────────────────────────────┐
│                  4. Scheduling               │
│                                              │
│    建立完整访问顺序约束                        │
│    拓扑排序                                  │
│    分析 Pass 合并条件                         │
│    确定执行顺序                               │
└──────────────────────┬───────────────────────┘
                       ▼
┌──────────────────────────────────────────────┐
│               5. Resource Planning           │
│                                              │
│    生命周期分析                               │
│    临时资源复用                               │
│    虚拟资源到物理资源映射                       │
│    验证最终资源绑定与合并结果                    │
└──────────────────────┬───────────────────────┘
                       ▼
┌──────────────────────────────────────────────┐
│                CompiledGraph                 │
│                                              │
│    Execution Plan                            │
│    Resource Mapping                          │
│    Pass Data                                 │
└──────────────────────┬───────────────────────┘
                       ▼
                Draw Preparation
                       │
                       ▼
                Graphics Execution
```

这依然是逻辑流程，后续实现时某些步骤可能需要交叉分析或者反复验证。

但到这里，GraphicsGraph 的核心设计方向已经比较明确了。

---

#### 六、接下来，我觉得应该讨论多个 GraphicsCommand 如何协作

这个问题现在已经无法绕开了，因为我们前面确定的几个设计目标会在这里交汇。

- 同一条渲染管线负责多个 Camera。
- 编辑器的各个 View 可以独立组织 GraphicsCommand。
- 未来希望支持多线程并行录制。
- GraphicsGraph 对内进行资源版本分析。
- 应该支持跨 Pass、跨 Camera 的资源依赖。

假设我们有一个比较常见的游戏场景。

```text
Shadow Camera ─────► ShadowMap ────────┐
                                       │
Reflection Camera ─► ReflectionTexture ┤
                                       │
                                       ▼
                                  Main Camera
                                       │
                                       ▼
                                    GameColor
                                       │
                                       ▼
                                      UI
```

这里可以有三种设计。

##### 方案 A：整帧共用一个 GraphicsCommand

```rust
let mut cmd = GraphicsCommand::new();

let shadow = render_shadow(&mut cmd);

let reflection = render_reflection(&mut cmd);

let color = render_main(
    &mut cmd,
    shadow,
    reflection,
);

render_ui(&mut cmd, color);
```

优点：

- 资源身份天然统一。
- 指令顺序明确。
- 内部资源版本分析简单。
- 使用方便。

缺点：

- 不方便并行录制。
- 不同模块共享一个可变对象。
- 编辑器各 View 的独立性受到一定限制。

##### 方案 B：多个独立 GraphicsCommand，共享帧级资源命名空间

```rust
let mut frame = GraphicsFrame::new();

let shadow = frame.create_texture(shadow_desc);
let reflection = frame.create_texture(reflection_desc);
let color = frame.create_texture(color_desc);
```

各个模块独立录制：

```rust
let mut shadow_cmd = frame.create_command();
let mut reflection_cmd = frame.create_command();
let mut main_cmd = frame.create_command();

render_shadow(&mut shadow_cmd, shadow);

render_reflection(&mut reflection_cmd, reflection);

render_main(
    &mut main_cmd,
    shadow,
    reflection,
    color,
);
```

最后统一提交：

```rust
frame.submit(shadow_cmd);
frame.submit(reflection_cmd);
frame.submit(main_cmd);

let graph = frame.compile();
```

优点：

- 不同 Command 可以访问同一个虚拟资源。
- 可以独立录制。
- 具有并行录制的扩展空间。
- 可以统一进行整帧资源生命周期分析。

缺点：

- 需要帧级资源身份管理。
- 需要明确跨 Command 的顺序语义。
- 多个 Command 写入同一资源时需要处理歧义。

##### 方案 C：多个独立 GraphicsCommand，通过显式导入导出连接

```rust
let mut shadow_cmd = GraphicsCommand::new();

let shadow = shadow_cmd.create_texture(desc);

render_shadow(&mut shadow_cmd, shadow);

let shadow_output = shadow_cmd.export(shadow);
```

另一个 Command：

```rust
let mut main_cmd = GraphicsCommand::new();

let shadow = main_cmd.import(shadow_output);

render_main(&mut main_cmd, shadow);
```

优点：

- 每个 Command 可以独立构建。
- 资源所有权和依赖关系明确。
- 天然适合模块化和部分并行录制。
- 可以限制跨模块访问内部临时资源。

缺点：

- 需要额外的导入导出接口。
- 跨 Command 共享大量资源时比较繁琐。
- 需要额外设计资源连接和身份解析。

---

**我目前比较倾向于 B，同时借鉴 C 的显式依赖表达能力。**

尤其是考虑到当前 KairosEngine 已经使用了多个 GraphicsCommand，完全可以沿着这个方向继续演进。

但在确定具体方案之前，我觉得还有一个更基础的问题值得听听你的看法：

**你认为未来 KairosEngine 中，GraphicsCommand 应该主要作为一个类似 Unity CommandBuffer 的独立指令容器存在，还是作为整帧 GraphicsGraph 提供的一个录制上下文存在？**

这两者在使用体验上可以做得很接近，但对资源所有权、并行录制、Command 是否可以跨帧复用，以及未来 RenderPipeline 的接口设计都会产生比较深远的影响。

<a id="turn-25"></a>

### 第 25 轮　改为内外统一版本化，多个 Command 共享命名空间

**用户**

1. 我现在又觉得直接对外做资源版本化好像更好，这样不需要内外两套逻辑，能让代码更简洁
2. B

**助手**

我重新考虑了一下，我觉得你这个判断很有道理。尤其是结合我们上一轮已经确定的**禁止 GraphicsGraph 自动插入额外 GPU 操作**这一原则，显式资源版本化的设计其实可以比我们之前设想的更加简单。

而且你第二点选择了 B，多个 GraphicsCommand 共享帧级资源命名空间。这两个决定放在一起，能够很好地解决跨 GraphicsCommand 的资源依赖表达问题。

不过，我们需要重新定义一下资源版本化的语义。

#### 一、显式版本化不一定意味着自动保留历史内容

我之前讨论方案 B 时，实际上将两个概念绑定在了一起。

1. 每一次资源写入都产生新的逻辑版本。
2. 所有历史版本的内容都可以被随时访问，必要时由编译器自动复制。

我们完全可以只采用第一条。

**资源版本用于表达数据依赖，资源内容的保留由管线开发者显式控制。**

举个例子：

```rust
let color = cmd.create_texture(desc);

let color = render_opaque(cmd, color);
let color = render_skybox(cmd, color);
let color = render_transparent(cmd, color);

cmd.present(color);
```

GraphicsGraph 得到：

```text
Color v0
    │
    ▼
 Opaque
    │
Color v1
    │
    ▼
 Skybox
    │
Color v2
    │
    ▼
Transparent
    │
Color v3
    │
    ▼
 Present
```

这四个版本默认属于同一条资源更新链，可以使用同一个物理纹理。

如果某个历史版本还有其他消费者，GraphicsGraph 可以尝试通过调整执行顺序满足依赖。

如果调整执行顺序仍然无法满足，就报告编译错误，由管线开发者决定是否需要额外的资源和 Copy 操作。

这样我们就不需要实现复杂的隐式资源保留机制了。

---

#### 二、A、B、C 三种方案重新对比

经过上一轮的讨论，我现在认为之前的 C 方案确实有些多余。

| 设计内容 | 对外可变，内部版本化 | 对外直接版本化 |
|---|---|---|
| 公共资源模型 | 可变资源 | 版本化资源 |
| 内部资源模型 | 版本化资源 | 版本化资源 |
| 最近一次写入追踪 | 需要 | 不需要通过录制顺序查找 |
| 跨 Command 依赖推导 | 需要额外规则 | 可以直接引用版本 |
| 多个写入者 | 依赖顺序判断 | 可以显式表达更新关系 |
| 历史结果引用 | 需要额外接口 | 可以直接引用 |
| API 资源传递 | 较少 | 略多 |
| 内外语义一致性 | 一般 | 高 |
| 图调试与可视化 | 需要还原内部版本 | 直接对应用户代码 |

尤其是我们打算采用 Rust，变量遮蔽可以很好地缓解资源版本传递带来的使用负担。

```rust
let color = render_opaque(cmd, color);
let color = render_skybox(cmd, color);
let color = render_transparent(cmd, color);
```

实际上这种代码本身就很清晰，数据是如何流动的一目了然。

我现在也更倾向于直接对外提供版本化资源。

---

#### 三、版本化资源如何与 Rust 类型系统结合？

这里有一个我觉得非常值得深入设计的地方。

既然我们采用 Rust，是否可以进一步利用所有权系统表达资源的更新关系？

##### 3.1 GraphTexture 的基础设计

例如：

```rust
pub struct GraphTexture {
    resource: TextureId,
    version: TextureVersion,
}
```

内部字段保持私有，用户无法自行构造新的资源版本。

对应的资源变化关系：

```text
GraphTexture
    ├── TextureId          逻辑纹理身份
    └── TextureVersion     纹理内容版本
```

读取资源时，不产生新版本。

```rust
let input = pass.sample(&color);
```

写入资源时，产生新的版本。

```rust
let color = pass.color_attachment(color, Load);
```

这又可以分成两种 Rust 接口设计。

###### 方案 A：GraphTexture 实现 Copy

```rust
#[derive(Clone, Copy)]
pub struct GraphTexture {
    resource: TextureId,
    version: TextureVersion,
}
```

使用方式：

```rust
let opaque = render_opaque(cmd, color);

let transparent = render_transparent(cmd, opaque);

render_debug(cmd, opaque);
```

开发者可以自由引用任意逻辑版本。

由 GraphicsGraph 判断这些访问是否合法、是否存在能够满足约束的执行顺序。

优点：

- 使用简单。
- 接近常规图形资源句柄。
- 易于表达渲染分支。
- 便于并行录制时传递资源。

缺点：

- 用户可能无意中引用已经过时的版本。
- 可以尝试对同一个旧版本发起多次写入。
- 更多错误要留到 Graph Compile 阶段发现。

###### 方案 B：GraphTexture 不实现 Copy 和 Clone

```rust
pub struct GraphTexture {
    resource: TextureId,
    version: TextureVersion,
}
```

读取时借用：

```rust
let input = pass.sample(&color);
```

写入时消耗旧版本：

```rust
let color = pass.color_attachment(color, Load);
```

这样就可以利用 Rust 的 Move 语义。

```rust
let opaque = render_opaque(cmd, color);

let transparent = render_transparent(cmd, opaque);

// 编译错误：opaque 已经被移动
render_debug(cmd, opaque);
```

需要读取旧内容的功能，必须在更新资源之前声明读取。

```rust
let opaque = render_opaque(cmd, color);

render_debug(cmd, &opaque);

let transparent = render_transparent(cmd, opaque);
```

注意，这里约束的是 CPU 侧资源声明的组织方式。实际 GPU 执行顺序仍然由 GraphicsGraph 根据依赖关系决定。

这种方式能够提前排除一部分错误，而且天然表达了一个资源版本只能产生一个后继写入版本的约束。

不过，它对独立录制、渲染分支和跨线程组织会有一定限制。

###### 方案 C：区分可写资源和只读资源引用

还可以进一步设计：

```rust
pub struct GraphTexture {
    resource: TextureId,
    version: TextureVersion,
}

#[derive(Clone, Copy)]
pub struct TextureRef {
    resource: TextureId,
    version: TextureVersion,
}
```

其中：

- `GraphTexture` 不实现 Copy，持有继续更新资源的能力。
- `TextureRef` 可以复制，只能用于读取特定版本。
- 两者都不能绕过 Pass Builder 的访问声明。

使用方式：

```rust
let color = render_opaque(cmd, color);

let opaque_ref = color.read();

let color = render_transparent(cmd, color);

render_debug(cmd, opaque_ref);
```

这样允许开发者自由传递只读版本，同时保证同一个资源更新链只有一个可写入口。

```text
                 GraphTexture v1
                        │
           ┌────────────┼────────────┐
           │            │            │
           ▼            ▼            ▼
      TextureRef    TextureRef    Move Write
           │            │            │
         SSAO         Debug          ▼
                              GraphTexture v2
```

如果 Debug 需要读取 v1，GraphicsGraph 会保证它的读取发生在覆盖 v1 之前。若其他依赖要求它必须发生在覆盖之后，就会产生无法满足的约束，并报告错误。

这个方案我觉得很有 Rust 的特点，但也需要评估额外类型是否值得。

我个人目前在 A 和 C 之间倾向于 C，因为我们的目标是尽可能让错误在编译阶段暴露，同时仍然希望支持并行录制。

---

#### 四、采用帧级共享资源命名空间

你第二点选择了 B，那么我们现在可以进一步明确 GraphicsFrame、GraphicsCommand 和 GraphicsGraph 的关系了。

我之前使用了 `GraphicsFrame` 这个暂定名称，表示一次完整的图构建环境。

```text
                       GraphicsFrame
                ┌────────────────────────┐
                │                        │
                │    Virtual Textures    │
                │    Virtual Buffers     │
                │    Resource Versions   │
                │    Imported Resources  │
                │                        │
                └───────────┬────────────┘
                            │
          ┌─────────────┬───┴─────────┬──────────────┐
          ▼             ▼             ▼              ▼
      Shadow Cmd   Reflection Cmd   Main Cmd      UI Cmd
          │             │             │              │
          └─────────────┴──────┬──────┴──────────────┘
                               ▼
                        GraphicsGraph
                               │
                               ▼
                         Graph Compile
                               │
                               ▼
                         CompiledGraph
```

这里各个模块的职责可以定义为：

| 模块 | 职责 |
|---|---|
| GraphicsFrame | 提供本帧资源身份和 Command 录制环境 |
| GraphicsCommand | 独立录制 Pass、资源访问和抽象指令 |
| GraphicsGraph | 统一分析所有 Command 的依赖关系 |
| CompiledGraph | 保存编译完成的执行计划 |

GraphicsCommand 在逻辑上仍然是独立的指令容器。

它们只需要共享本帧的资源命名空间。

---

#### 五、显式版本化对多个 GraphicsCommand 有什么帮助？

我们用上一轮的例子进一步说明。

假设有四个 GraphicsCommand：

```text
ShadowCommand
ReflectionCommand
MainCommand
UICommand
```

其中：

- ShadowCommand 产生 ShadowMap。
- ReflectionCommand 产生 ReflectionTexture。
- MainCommand 使用这两张纹理绘制场景。
- UICommand 继续向 MainCommand 的结果绘制 UI。

##### 5.1 使用版本化资源

概念代码如下：

```rust
let mut frame = GraphicsFrame::new();

let mut shadow_cmd = frame.create_command();
let mut reflection_cmd = frame.create_command();
let mut main_cmd = frame.create_command();
let mut ui_cmd = frame.create_command();
```

组织渲染任务：

```rust
let shadow = render_shadow(
    &mut shadow_cmd,
    scene,
);

let reflection = render_reflection(
    &mut reflection_cmd,
    scene,
);

let color = render_main(
    &mut main_cmd,
    scene,
    shadow.read(),
    reflection.read(),
);

let color = render_ui(
    &mut ui_cmd,
    color,
);

frame.present(color);
```

最后提交：

```rust
frame.submit(ui_cmd);
frame.submit(main_cmd);
frame.submit(shadow_cmd);
frame.submit(reflection_cmd);

let graph = frame.compile()?;
```

注意，我故意打乱了提交顺序。

对于这里已经通过资源完整表达的依赖关系，GraphicsGraph 依然可以正确还原执行顺序。

```text
ShadowCommand                 ReflectionCommand
      │                              │
      ▼                              ▼
ShadowMap v1                 ReflectionTexture v1
      │                              │
      └──────────────┬───────────────┘
                     ▼
                 MainCommand
                     │
                     ▼
                 Color v1
                     │
                     ▼
                  UICommand
                     │
                     ▼
                 Color v2
                     │
                     ▼
                   Present
```

因为 UICommand 明确要求 Color v1，并产生 Color v2。

它不会因为先提交就错误地在 MainCommand 之前执行。

这是显式版本化相当有价值的优势。

当然，对于具有外部副作用、或者没有通过资源表达的顺序要求，仍然需要显式顺序约束。

##### 5.2 如果使用可变资源模型

```rust
let color = frame.create_texture(desc);

render_main(&mut main_cmd, color);
render_ui(&mut ui_cmd, color);
```

两个 Command 都声明自己需要写入 Color。

如果它们独立录制并且被乱序提交，GraphicsGraph 很难仅凭两个写入行为知道哪个应该先执行。

我们就需要增加其他机制：

```rust
ui_cmd.after(main_cmd);
```

或者强制保证提交顺序。

而采用显式版本化以后，资源更新关系本身已经表达了这部分顺序。

这也是为什么我认为你这轮的两个选择实际上是相互促进的。

---

#### 六、帧级共享资源与多线程并行录制

另一个需要考虑的问题是，如何避免 GraphicsFrame 成为一个全局加锁的资源管理对象。

例如我们肯定不希望最终变成：

```rust
let frame = Arc::new(Mutex::new(GraphicsFrame::new()));
```

然后每次创建虚拟纹理、每次声明资源访问都需要加锁。

这会抵消很多并行录制的收益。

我认为这里有一个比较自然的设计。

##### 6.1 每个 Command 独立分配局部资源 ID

例如：

```rust
struct TextureId {
    command: CommandId,
    local: LocalTextureId,
}
```

每个 Command 拥有独立的资源创建空间。

```text
GraphicsFrame
│
├── Command 0
│   ├── Texture (0, 0)
│   ├── Texture (0, 1)
│   └── Texture (0, 2)
│
├── Command 1
│   ├── Texture (1, 0)
│   └── Texture (1, 1)
│
└── Command 2
    ├── Texture (2, 0)
    ├── Texture (2, 1)
    └── Texture (2, 2)
```

虽然资源由 Command 局部创建，但其身份在整帧内唯一。

因此：

```rust
let shadow = shadow_cmd.create_texture(desc);
```

返回的资源可以直接被其他 Command 使用。

```rust
main_cmd.render_pass("Opaque", |mut pass| {
    let shadow = pass.sample(shadow.read());

    // ...
});
```

构建 GraphicsGraph 时，再将这些局部资源整理成统一的紧凑资源表。

这样大多数录制操作可以只修改 Command 自己的数据。

同样，版本身份也可以由产生该版本的 Command 局部分配，或通过唯一写入所有权进行推进。

##### 6.2 需要注意帧间误用

既然 GraphTexture 是帧内的虚拟资源，那么原则上不能被下一帧继续使用。

例如：

```rust
// Frame N
let color = cmd.create_texture(desc);

// Frame N + 1
cmd.sample(color); // 非法
```

这里可以考虑两种保护方式：

- 利用 Rust 生命周期限制 GraphTexture 的作用范围。
- 使用带帧身份的资源句柄，在图构建或编译边界进行检查。

这一点与之前讨论的 AssetSystem 中持久资源的 Handle 不同。

```text
Handle<Texture>
    可以跨帧持有
    表示持久资产

GraphTexture
    只在当前图构建范围内有效
    表示虚拟图资源
```

跨帧使用的纹理，例如 TAA History、持久 RenderTexture，需要在每一帧通过显式 Import 引入图中。

---

#### 七、这里有一个新的问题：版本化资源是否一定需要独立的 Version 字段？

我在思考内部实现的时候，发现我们甚至可能不需要传统意义上的版本号。

例如：

```rust
struct GraphTexture {
    id: TextureId,
    version: u32,
}
```

实际上，GraphicsGraph 真正需要知道的是：

- 这次资源内容由谁产生。
- 它更新的是哪个逻辑资源。
- 它的前驱版本是什么。
- 谁在消费它。

那么我们也可以直接让每次写入产生一个新的资源记录。

```rust
struct TextureVersion {
    resource: TextureId,
    producer: PassId,
    previous: Option<TextureVersionId>,
}
```

而暴露给用户的 GraphTexture 只保存：

```rust
pub struct GraphTexture {
    version: TextureVersionId,
}
```

内部数据类似于：

```text
Texture Table

Texture 0
    Format: RGBA16Float
    Size: 1920 × 1080

Version Table

Version 0
    Resource: Texture 0
    Producer: OpaquePass

Version 1
    Resource: Texture 0
    Producer: SkyboxPass
    Previous: Version 0

Version 2
    Resource: Texture 0
    Producer: TransparentPass
    Previous: Version 1
```

这样一来，资源版本本质上就是图中的一个数据节点。

```text
       ┌─────────────┐
       │ OpaquePass  │
       └──────┬──────┘
              ▼
       ┌─────────────┐
       │  Version 0  │
       └──────┬──────┘
              ▼
       ┌─────────────┐
       │ SkyboxPass  │
       └──────┬──────┘
              ▼
       ┌─────────────┐
       │  Version 1  │
       └──────┬──────┘
              ▼
       ┌─────────────┐
       │ Transparent │
       └──────┬──────┘
              ▼
       ┌─────────────┐
       │  Version 2  │
       └─────────────┘
```

这对于后续依赖分析、资源可视化、图调试也很自然。

至于内部是否真的需要使用二分图结构，可以等我们详细设计 GraphicsGraph 的数据结构时再讨论。

---

#### 八、现在更新一下已经确定的设计

| 设计项 | 已确定方向 |
|---|---|
| RenderPipeline | 统一组织整帧多个 Camera 的渲染 |
| 管线扩展 | 内置管线与用户管线共享公共抽象 |
| GraphicsCommand | 分层图形指令抽象 |
| 指令录制 | B2，立即录制抽象指令，延迟 GPU 编码 |
| Pass 资源访问 | 显式声明，使用 Rust 类型系统限制 |
| 图资源模型 | **对外、对内统一使用版本化资源** |
| 多 Command 协作 | **共享帧级资源命名空间，独立录制** |
| 物理资源分配 | Graph Compile 阶段统一规划 |
| 自动 GPU 操作 | 禁止隐式 Copy、Blit 等额外操作 |
| RenderQueue | 保留，支持可配置排序和合批 |
| Draw Preparation | 图编译前后分阶段准备 |
| AssetSystem | 持久资产及其运行时表示 |
| 跨帧并行 | 独立渲染执行环境 |

---

#### 九、下一步我想讨论两个具体问题

现在已经到了可以进一步确定 GraphicsCommand 公共接口形态的阶段。

###### 1. GraphTexture 应该采用哪一种所有权设计？

| 方案 | 设计 |
|---|---|
| A | GraphTexture 可自由 Copy，由图编译器校验版本访问 |
| B | GraphTexture 不可 Copy，读取借用、写入消耗所有权 |
| C | GraphTexture 持有唯一写入能力，TextureRef 可以自由复制并读取特定版本 |

我目前倾向于 **C**，但希望避免为了类型安全引入过多使用成本。

###### 2. GraphicsCommand 是否应该允许复用？

之前我们讨论的 GraphicsCommand 一直是每帧重新录制的。

但考虑到你有 Unity CommandBuffer 的开发经验，我觉得值得单独讨论这一点。

例如一些场景：

- 静态场景几何绘制。
- 固定的后处理流程。
- 编辑器固定的背景和网格。
- 长期不发生变化的离屏渲染任务。

是否希望允许用户提前录制一个 GraphicsCommand，然后在后续多帧重复提交？

如果允许，就需要区分帧内虚拟资源、持久资源以及每帧重新绑定的参数。

如果不允许，GraphicsCommand 就可以具有严格的帧生命周期，整个类型系统、资源版本化和并行录制设计都会简单不少。

我目前倾向于**先将 GraphicsCommand 定义为严格的帧内对象，将可复用的绘制数据、GPU Pipeline、RenderBundle 等能力放在其他层次处理**。

因为录制渲染流程本身的成本未必很高，真正值得缓存的通常是昂贵的准备工作。但这一点我们也可以结合你以往使用 CommandBuffer 的实际经验继续讨论。

<a id="turn-26"></a>

### 第 26 轮　Rust 所有权、一次性 Command 与 GraphicsBundle

**用户**

1. 我觉得在Rust下，用rust本身的所有全机制就够了，需要用额外的成本再构造一套东西吗？
2. 我觉得先不考虑GraphicsCommand的复用来引入复杂度，两个原因：1. 在实际游戏开发/运行中，很少有GraphicsCommand的复用场景。2. 这个概念一般应该对应一个专门的GraphicsBundle

**助手**

我觉得你说得有道理。重新审视了一下我上一轮提出的方案 C，确实有些重复设计了。

Rust 本身已经提供了共享读取、独占修改、所有权转移和生命周期约束。我们应该先充分利用这些能力，遇到它无法解决的实际问题时，再考虑引入额外的类型。

#### 一、直接使用 Rust 所有权机制管理资源版本

我们采用上一轮的方案 B，并进一步简化。

```rust
pub struct GraphTexture {
    id: TextureVersionId,
}
```

不实现 `Copy` 和 `Clone`。

资源的访问遵循 Rust 原生语义。

| 操作 | Rust 语义 | Graph 语义 |
|---|---|---|
| `&GraphTexture` | 共享借用 | 读取当前资源版本 |
| `GraphTexture` | 所有权转移 | 消耗当前版本，产生新版本 |
| 返回 `GraphTexture` | 返回所有权 | 返回更新后的资源版本 |

例如：

```rust
let color = cmd.create_texture(color_desc);
let depth = cmd.create_texture(depth_desc);

let (color, depth) = render_opaque(cmd, color, depth);

let color = render_skybox(cmd, color, &depth);

let color = render_transparent(cmd, color, &depth);

let color = render_post_process(cmd, &color);

cmd.present(color);
```

通过函数签名，就能够清晰地看出不同 Pass 对资源的访问需求。

```rust
fn render_opaque(
    cmd: &mut GraphicsCommand,
    color: GraphTexture,
    depth: GraphTexture,
) -> (GraphTexture, GraphTexture);
```

```rust
fn render_skybox(
    cmd: &mut GraphicsCommand,
    color: GraphTexture,
    depth: &GraphTexture,
) -> GraphTexture;
```

```rust
fn render_post_process(
    cmd: &mut GraphicsCommand,
    input: &GraphTexture,
) -> GraphTexture;
```

其中：

- Opaque 更新 Color 和 Depth。
- Skybox 更新 Color，只读取 Depth。
- PostProcess 读取输入纹理，创建新的输出纹理。

这对于使用者来说也很自然。

##### 1.1 多个 Pass 读取同一个资源

```rust
let depth = render_depth_prepass(cmd);

let ao = render_ssao(cmd, &depth);

let shadow_mask = render_screen_shadow(cmd, &depth);

let fog = render_fog(cmd, &depth);
```

没有额外的 `TextureRef`，也不需要调用 `.read()`。

Rust 本身就允许多个共享借用。

##### 1.2 防止资源版本被重复写入

```rust
let color = render_opaque(cmd, color);

let transparent = render_transparent(cmd, color);

let skybox = render_skybox(cmd, color); // 编译错误
```

因为 `color` 已经被移动到了 `render_transparent()` 中。

如果希望在透明物体之前绘制天空盒，就应该写成：

```rust
let color = render_opaque(cmd, color);
let color = render_skybox(cmd, color);
let color = render_transparent(cmd, color);
```

这样天然保证了资源更新链的唯一性。

##### 1.3 如果确实需要保留旧内容

例如水面折射。

```rust
let color = render_opaque(cmd, color);

let opaque_copy = cmd.copy_texture_to_new(&color);

let color = render_water(cmd, color, &opaque_copy);
```

或者需要在编辑器中预览中间结果：

```rust
let color = render_opaque(cmd, color);

if debug.show_opaque {
    let preview = cmd.copy_texture_to_new(&color);

    debug_view.set_texture(preview);
}

let color = render_transparent(cmd, color);
```

这和我们已经确定的禁止隐式复制原则完全一致。

---

#### 二、这种设计对 B2 录制方式非常友好

这里有一个值得说明的关键点。

假设我们这样编写 SSAO：

```rust
fn render_ssao(
    cmd: &mut GraphicsCommand,
    depth: &GraphTexture,
    normals: &GraphTexture,
) -> GraphTexture {
    let ao = cmd.create_texture(ao_desc());

    cmd.render_pass("SSAO", |mut pass| {
        let depth = pass.sample(depth);
        let normals = pass.sample(normals);

        let ao = pass.color_attachment(ao, Clear);

        let mut cmd = pass.commands();

        cmd.set_texture(0, depth);
        cmd.set_texture(1, normals);
        cmd.draw_fullscreen(ssao_material);

        ao
    })
}
```

由于我们选择 B2，所有 Rust 借用都可以在录制过程中结束。

内部保存的数据只需要包含资源 ID、访问类型和指令参数。

例如：

```rust
struct RecordedPass {
    accesses: Vec<ResourceAccess>,
    instructions: Vec<RenderInstruction>,
}
```

```rust
enum ResourceAccess {
    Sample(TextureVersionId),

    ColorAttachment {
        previous: TextureVersionId,
        output: TextureVersionId,
        load: LoadAction,
    },

    // ...
}
```

用户手里的 `GraphTexture` 可以利用所有权限制错误使用，而 GraphicsCommand 内部可以使用轻量、可复制的 ID 存储录制结果。

```text
用户侧
    GraphTexture
    &GraphTexture
    Rust 所有权与借用
            │
            ▼
    GraphicsCommand 录制
            │
            ▼
引擎内部
    TextureVersionId
    ResourceAccess
    RenderInstruction
```

没有必要让用户侧的 Rust 借用一直持续到 GraphicsGraph 编译和 GPU 执行阶段。

这也有利于未来跨帧并行。

###### 那么之前的 SampledTexture 等类型还需要吗？

我认为仍然有必要保留它们，但职责需要明确区分。

```rust
let depth = pass.sample(&depth);
```

这里获得的 `SampledTexture<'pass>` 解决的是另外一个问题：

**确保录制的绘制指令只能访问当前 Pass 已经声明过的资源，并且访问方式正确。**

Rust 的普通 `&GraphTexture` 只能表达共享借用，无法单独证明这个资源已经向当前 Pass 声明过采样访问。

因此：

| 类型 | 是否保留 | 原因 |
|---|---|---|
| `GraphTexture` | 保留 | 表达虚拟纹理及其版本 |
| `TextureRef` | 取消 | 使用 `&GraphTexture` 即可 |
| `SampledTexture<'pass>` | 保留 | 表达当前 Pass 的采样权限 |
| `StorageTexture<'pass>` | 保留 | 表达当前 Pass 的存储访问权限 |

这样每一个类型都有明确的存在价值。

---

#### 三、Rust 所有权机制还能帮助我们组织并行录制

例如：

```rust
let depth = render_depth_prepass(&mut depth_cmd);
```

接下来 SSAO 和屏幕空间阴影都需要读取 Depth。

概念上可以这样并行执行：

```rust
let (ao, shadow) = join(
    || render_ssao(&mut ao_cmd, &depth),
    || render_screen_shadow(&mut shadow_cmd, &depth),
);
```

完成后，后续 Pass 可以继续取得 Depth 的所有权。

```rust
let (color, depth) = render_opaque(
    &mut opaque_cmd,
    color,
    depth,
    &ao,
    &shadow,
);
```

这里 Rust 已经帮助我们表达了 CPU 录制阶段的访问限制。

不过，需要注意一个区别：

- Rust 所有权保障的是 CPU 侧资源句柄及录制行为的安全性。
- GraphicsGraph 保障的是录制完成之后 GPU 任务的资源依赖和执行顺序。

即使 CPU 侧的借用已经结束，GraphicsGraph 仍需要记录之前的读取行为，避免 GPU 在读取完成之前覆盖资源。

两者各自解决不同阶段的问题。

---

#### 四、GraphicsCommand 不考虑跨帧复用

这一点我也赞同，尤其是你提到 GraphicsBundle 的概念。

如果我们现在为了支持 GraphicsCommand 跨帧复用，就必须提前解决：

- 帧内虚拟资源如何重新绑定。
- 资源版本如何重新生成。
- Camera 数据如何更新。
- RenderTarget 尺寸发生变化时如何处理。
- 资产热更新后如何使录制内容失效。
- Pipeline 变化后如何重新验证指令。
- 多个在途帧如何安全地共享录制内容。

这些复杂度很可能远大于实际收益。

因此我们可以直接规定：

**GraphicsCommand 是一次性的帧内录制对象。**

其生命周期为：

```text
Create
   ↓
Record
   ↓
Submit
   ↓
Compile
   ↓
Prepare
   ↓
Execute
   ↓
Release
```

这里甚至可以直接通过 Rust 所有权保证一次性提交。

```rust
impl GraphicsFrame {
    pub fn submit(&mut self, command: GraphicsCommand) {
        self.commands.push(command);
    }
}
```

```rust
let mut cmd = frame.create_command();

render_scene(&mut cmd);

frame.submit(cmd);

frame.submit(cmd); // 编译错误
```

不需要额外维护一个 `submitted: bool` 来防止重复提交。

同样，图构建也可以消费整个帧录制环境。

```rust
let graph = frame.compile()?;
```

```rust
impl GraphicsFrame {
    pub fn compile(self) -> Result<CompiledGraph, GraphError>;
}
```

这样编译完成后，原来的 GraphicsFrame 就无法继续添加新的 Command。

当然，一次性使用不意味着每帧都必须重新申请所有 CPU 内存。内部仍然可以复用 Vec 容量、Arena、临时存储池等分配资源。

---

#### 五、GraphicsBundle 的定位

我认为你提出的 GraphicsBundle 很适合作为未来独立的扩展方向。

它和 GraphicsCommand 应该有不同的职责。

| 特性 | GraphicsCommand | GraphicsBundle |
|---|---|---|
| 生命周期 | 当前帧 | 可跨帧 |
| 使用次数 | 一次 | 多次 |
| 声明图资源 | 支持 | 通常由调用者提供 |
| 创建临时纹理 | 支持 | 优先由外部组织 |
| 组织 RenderPass | 支持 | 第一版可限制在 Pass 内 |
| 录制绘制指令 | 支持 | 支持 |
| 动态参数 | 当前帧直接提供 | 需要专门的参数绑定机制 |
| 参与图编译 | 直接参与 | 通过所在 Pass 表达访问需求 |
| 当前实施需求 | 必须 | 暂缓 |

例如未来可能这样使用：

```rust
let bundle = device.create_graphics_bundle(|cmd| {
    cmd.set_pipeline(grid_pipeline);
    cmd.set_vertex_buffer(0, grid_vertices);
    cmd.draw(0..vertex_count);
});
```

后续每帧：

```rust
cmd.render_pass("Editor Grid", |mut pass| {
    let color = pass.color_attachment(color, Load);

    let mut cmd = pass.commands();

    cmd.execute_bundle(&bundle);

    color
});
```

甚至可以进一步考虑利用 wgpu 自身的 RenderBundle 能力。

但我建议现在只明确 GraphicsBundle 和 GraphicsCommand 的职责区别，暂不引入任何相关类型或预留复杂接口。

未来有真实需求和性能数据之后再设计。

---

#### 六、现在的整体架构已经比较清晰了

结合这几轮确定的内容，我重新整理一下核心对象之间的关系。

```text
                    RenderPipeline
                          │
                          ▼
                    GraphicsFrame
                          │
          ┌───────────────┼───────────────┐
          ▼               ▼               ▼
    GraphicsCommand  GraphicsCommand  GraphicsCommand
          │               │               │
          ├─ RenderPass    ├─ ComputePass   ├─ CopyPass
          ├─ Resource     ├─ Resource      ├─ Resource
          └─ Instruction  └─ Instruction   └─ Instruction
          │               │               │
          └───────────────┼───────────────┘
                          ▼
                    GraphicsGraph
                          │
                   Analyze / Compile
                          │
                          ▼
                    CompiledGraph
                          │
                    Prepare Draw
                          │
                          ▼
                       Execute
                          │
                          ▼
                         wgpu
```

资源的生命周期则是：

```text
持久资源

AssetSystem
    │
    ├── Mesh
    ├── Material
    ├── Shader
    └── GpuTexture
            │
            ▼
          Import
            │
            ▼
──────────────────────────────────────
帧内资源

GraphicsFrame
    │
    ├── GraphTexture
    ├── GraphBuffer
    ├── ResourceVersion
    └── GraphicsCommand
            │
            ▼
       Graph Compile
            │
            ▼
      Physical Resources
──────────────────────────────────────
```

其中：

- `GraphTexture` 和 `GraphBuffer` 使用所有权表达版本更新。
- 读取使用共享借用。
- 写入消耗旧版本，返回新版本。
- Pass 内部使用类型限制资源访问能力。
- GraphicsCommand 独立录制，一次性提交。
- GraphicsFrame 统一提供资源命名空间。
- GraphicsGraph 禁止隐式插入额外 GPU 操作。
- GraphicsBundle 留给将来的跨帧复用场景。

---

#### 七、接下来我发现一个更值得讨论的问题

现在我们已经明确了 GraphicsFrame、GraphicsCommand、GraphicsGraph 和 CompiledGraph 的大部分职责。

但仔细看上面的架构，我开始怀疑：

**我们真的需要同时存在 GraphicsFrame 和 GraphicsGraph 两个独立的公共概念吗？**

目前提出的 GraphicsFrame 主要负责：

- 创建虚拟资源。
- 创建 GraphicsCommand。
- 接收提交的 GraphicsCommand。
- 管理帧内资源身份。
- 发起图编译。

而这些职责实际上也完全可以由 GraphicsGraph 的构建阶段承担。

例如：

```rust
let mut graph = GraphicsGraph::new();

let mut shadow_cmd = graph.create_command();
let mut main_cmd = graph.create_command();

let shadow = render_shadow(&mut shadow_cmd);

let color = render_main(
    &mut main_cmd,
    &shadow,
);

graph.submit(shadow_cmd);
graph.submit(main_cmd);

graph.present(color);

let compiled = graph.compile()?;
```

那么整个公共模型可以进一步简化成：

```text
GraphicsGraph
    │
    ├── GraphicsCommand
    ├── GraphTexture
    ├── GraphBuffer
    └── Pass
    │
    ▼
CompiledGraph
    │
    ▼
Execute
```

GraphicsGraph 表示正在构建的图，CompiledGraph 表示已经编译完成的图，通过 Rust 的类型和所有权表达不同阶段。

我目前更倾向于这个设计。

如果未来跨帧并行需要一个 `RenderFrame`，它可以专门承载从游戏逻辑移交给渲染执行环境的场景、视图和资产数据，与 GraphicsGraph 保持清晰的职责区别。

这样还能减少一层公共抽象，避免我们在重构过程中逐渐引入过多的 Context、Frame 和 Manager。

你觉得这里是否还需要保留独立的 GraphicsFrame？还是直接让 GraphicsGraph 同时承担图构建入口的职责？

<a id="turn-27"></a>

### 第 27 轮　由 GraphicsGraph 直接建图，停在 RenderPipeline 与 ECS

**用户**

我觉得直接让GraphicsGraph承担图构建入口的职责就可以了，没必要再引入一个GraphicsFrame

**助手**

那就确定下来，**由 GraphicsGraph 直接承担图构建入口的职责，取消 GraphicsFrame。**

这样整个公共接口就比较简洁了。

##### 一、GraphicsGraph 的使用方式

以一个简单的游戏渲染流程为例：

```rust
let mut graph = GraphicsGraph::new();

let mut shadow_cmd = graph.create_command("Shadow");
let mut main_cmd = graph.create_command("Main");
let mut ui_cmd = graph.create_command("UI");

let shadow = render_shadow(&mut shadow_cmd, scene);

let color = render_main(
    &mut main_cmd,
    scene,
    &shadow,
);

let color = render_ui(&mut ui_cmd, color);

graph.submit(shadow_cmd);
graph.submit(main_cmd);
graph.submit(ui_cmd);

graph.present(color);

let compiled = graph.compile()?;
```

这里 `create_command()` 返回独立的录制对象，不长期持有对 GraphicsGraph 的可变借用，从而允许多个 Command 并行录制。

`submit()` 消耗 GraphicsCommand 的所有权，`compile()` 消耗 GraphicsGraph 的所有权。

整个生命周期直接通过 Rust 类型系统表达。

##### 二、核心对象的职责

| 类型 | 职责 |
|---|---|
| `GraphicsGraph` | 图构建入口、资源命名空间、Command 汇集、图编译 |
| `GraphicsCommand` | 独立录制渲染任务与抽象指令 |
| `GraphTexture` | 版本化虚拟纹理 |
| `GraphBuffer` | 版本化虚拟缓冲区 |
| `CompiledGraph` | 编译完成的执行计划与资源映射 |
| `GraphicsBundle` | 未来考虑的可复用指令集合，暂不实现 |

```text
                  GraphicsGraph
                 /      │       \
                /       │        \
           Command   Command   Command
               \        │        /
                \       │       /
                 └── Submit ──┘
                        │
                     Compile
                        │
                        ▼
                  CompiledGraph
                        │
                  Draw Preparation
                        │
                     Execute
                        │
                       wgpu
```

GraphicsGraph 内部仍然可以根据职责拆分资源表、依赖分析、调度、资源分配等模块，无需将这些实现细节全部暴露给使用者。

---

##### 三、GraphicsGraph 的架构方向基本确定了

到目前为止，我认为这个专题已经有了比较完整的设计共识。

| 设计项 | 确定方案 |
|---|---|
| 图构建入口 | GraphicsGraph |
| 图构建粒度 | 整帧统一建图 |
| Command 组织 | 多个 Command 共享资源命名空间，独立录制 |
| Command 生命周期 | 一次性，不跨帧复用 |
| 指令录制 | B2，立即录制抽象指令，延迟 GPU 编码 |
| 资源模型 | 对内、对外统一版本化 |
| 资源读取 | Rust 共享借用 |
| 资源更新 | 消耗旧版本所有权，返回新版本 |
| Pass 资源访问 | 显式声明，类型系统约束 |
| 物理资源 | 编译阶段规划生命周期及复用 |
| 自动插入 GPU 操作 | 禁止隐式 Copy、Blit 等额外操作 |
| 图优化 | 依赖分析、裁剪、调度、合法 Pass 合并 |
| 合批 | 独立 Draw Preparation 阶段 |
| 渲染排序 | 可配置，允许关闭 |

进一步的图算法和内部数据结构，我觉得可以留到详细设计阶段再展开。

---

#### 四、接下来应该回到 RenderPipeline 和 ECS 的关系

现在我们已经比较清楚 RenderPipeline **通过什么接口组织渲染**了，但还没有解决 RenderPipeline **自身应该如何定义和运行**。

我想重新拿出最开始讨论的三个方案。

###### 方案 A：RenderPipeline 是一个 Trait

```rust
pub trait RenderPipeline {
    fn render(
        &self,
        graph: &mut GraphicsGraph,
        context: &RenderContext,
    );
}
```

```rust
impl RenderPipeline for ForwardPipeline {
    fn render(
        &self,
        graph: &mut GraphicsGraph,
        context: &RenderContext,
    ) {
        // 组织整帧渲染任务
    }
}
```

###### 方案 B：RenderPipeline 是一个 ECS System

```rust
fn forward_pipeline(
    mut graph: ResMut<GraphicsGraph>,
    scene: Res<RenderScene>,
    views: Res<RenderViews>,
    settings: Res<ForwardSettings>,
    lighting: Res<LightingData>,
) {
    // 组织整帧渲染任务
}
```

###### 方案 C：RenderPipeline 是一个 Plugin 组织的 System 集合

```rust
pub struct ForwardPipelinePlugin;

impl Plugin for ForwardPipelinePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<ForwardSettings>();

        app.add_systems(Prepare, (
            prepare_lighting,
            prepare_shadows,
            prepare_render_queues,
        ));

        app.add_systems(
            Render,
            build_forward_pipeline,
        );
    }
}
```

其中 `build_forward_pipeline` 是负责组织渲染流程的 System，内部使用我们已经确定的 GraphicsGraph 和 GraphicsCommand。

---

我现在比较倾向于 **C，并且希望进一步探讨是否有必要定义一个独立的 `RenderPipeline` Trait**。

因为按照 KairosEngine 现有 ECS 的设计理念：

- 配置可以是 Resource。
- 数据准备可以是 System。
- 渲染流程组织可以是 System。
- 功能注册可以是 Plugin。
- CPU 侧执行顺序可以由 Schedule 管理。
- GPU 任务依赖可以由 GraphicsGraph 管理。

这样看来，RenderPipeline 完全可以作为一个架构概念存在，由 Plugin、Resource 和 System 共同实现。

但这里也有一个实际问题。

假设编辑器 Scene View 希望复用 ForwardPipeline 的场景绘制能力，并且在之后追加 Gizmo 和 Outline。如果 ForwardPipeline 完全由一组 ECS System 构成，Scene View 应该怎样复用这部分能力？

我觉得这个问题很适合用来检验我们接下来的设计。

**你更希望 RenderPipeline 是一个能够被直接调用的独立抽象，还是像现有 ECS 和 AssetSystem 一样，通过 Plugin、System、Resource 的组合来实现？**
