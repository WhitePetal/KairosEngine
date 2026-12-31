# 渲染管线重构：架构讨论与待决问题

2026-12-31 · 源码基线 `ddf23cc2` · [单帧流程图、模块架构图与地板纹理重载](../research/render-pipeline-current.md) · [AssetSystem 扩展](./asset-system-extension-conversation.md)

**当前判断：继续讨论架构，暂缓整体实施。** [第 17 轮](#turn-17)重新评估了准备程度。下一次先决定渲染管线的可编程范围。用“开发者怎样增加一个 SSAO Pass”检验接口，再看同一套机制能否支持用户定义完整管线。前一轮的 M0～M6 属于早期建议，尚未确定分期。

## 已对齐的方向与边界

- **GraphicsGraph。** [第 11 轮](#turn-11)的 B 确定了完整 FrameGraph 的定位，处理 Pass 依赖、资源读写、编译、临时资源生命周期和执行计划。持久资产、材质与 Pipeline 特化另行组织。
- **ECS 与跨帧并行。** 复用 System、Resource、Schedule，避免集中式 Manager。用户希望考虑 CPU 游戏逻辑与渲染跨帧并行，倾向[方案三](#turn-12)，由主 World 向独立渲染执行环境移交所需数据。第二个 ECS World、是否保留正式单线程模式等细节仍需验证。
- **运行时刷新。** 延续 [M3 的前提](./m3-render-pipeline-conversation.md)。点击 Play 时等待影响运行的提交和刷新，成功后自动启动。Play 期间允许异步 Apply，准备新版本时继续使用旧版，安全帧边界切换。渲染重构已从 Inspector M3 拆出。
- **与资产侧的分工。** [AssetSystem 扩展](./asset-system-extension-conversation.md)处理共享身份、表示的独立驻留和强引用。渲染侧负责 GPU 准备、兼容性检查、帧内可见版本和安全回收。不能因 Game 面板关闭就无法完成刷新。

## 下一轮从哪里讨论

以下按建议顺序列出需要回答的问题。先用一个真实用例走通接口，再决定具体类型和模块。

| 主题 | 需要作出的设计选择 |
| --- | --- |
| 可编程范围 | 用户可以扩展内置 Pass，还是也能定义完整管线？Camera 如何选择或切换管线？ |
| RenderPipeline、GraphicsGraph 与 Pass | 谁声明任务，谁组织 Pass，谁编译与执行？增加 SSAO 需要改动哪些模块？ |
| 图编译与资源 | 每帧还是按视图建图？怎样表达导入、历史和临时资源？怎样验证共享依赖、裁剪、合并与拓扑顺序？ |
| ECS 与图调度 | 哪些依赖由 System 访问表达，哪些由图的资源读写表达？两套调度在哪里交换数据？ |
| Camera 到 DrawCall | 场景、视图与 Pass 分别持有哪些数据？在哪里剔除、选 LOD、排序和合批？ |
| 材质与管线 | 同一材质参与阴影、深度和颜色绘制时，如何派生变体、布局与缓存键？ |
| 跨帧执行 | 谁持有 Window、Surface 与 egui？怎样交接帧数据、限制在途帧、处理背压、Resize 和退出？ |
| 编辑器与迁移 | 用 Game、Scene 和预览验证边界，制定兼容、迁移和性能验收计划。 |

## 源码走读入口

1. [redraw](../../kairos_engine/src/runtime.rs#L294) 依次调用更新、宿主录制、建图和呈现。[Extract](../../kairos_graphics/src/extract.rs#L36) 生成视图列表，[执行 Pass](../../kairos_graphics/src/render_pipeline.rs#L609)仍直接读取同一个 World 的资产。
2. 对照[建图](../../kairos_graphics/src/graphics_graph/graph.rs#L29)和[执行顺序](../../kairos_graphics/src/render_pipeline.rs#L464)，用有共享前驱的菱形图检查顺序。另需核对 Pass 合并是否保留 VP、附件语义，以及实例分组是否改变顺序敏感绘制。
3. 对照 [PipelineKey](../../kairos_graphics/src/render_pipeline.rs#L54) 与[实际创建参数](../../kairos_graphics/src/render_pipeline.rs#L1180)，检查纹理布局、颜色格式和深度目标的兼容条件。
4. [宿主](../../kairos_editor_app/src/host.rs#L468)追加 Game 和 egui 命令。[GameViewHost](../../kairos_editor_app/src/game_view.rs#L55)轮询上次回传的纹理句柄。区分资产写回、GPU 可用、面板采样三个时点。现状图来自静态走读，尚未做 GPU 抓帧。

## 逐轮对话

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
