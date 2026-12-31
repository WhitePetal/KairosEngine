# M3 渲染管线重构与运行时资产刷新

2026-12-31 · 讨论基线 `ddf23cc2` · 已确定从 M3 拆出渲染管线重构，范围尚未选定。

**后续讨论**　[AssetSystem 扩展](./asset-system-extension-conversation.md)记录运行时表示、Handle 和驻留策略，[首轮纹理表示](../plan/asset-system-extension/README.md)已落地。[渲染管线重构](./render-pipeline-refactor-conversation.md)已确定建图与录制方向，见[开工规划](../plan/render-pipeline-refactor/README.md)与[下一会话议题](./render-pipeline-refactor-next.md)。以下保留第 8 轮结束时的问题和候选范围。

**第 8 轮的交接问题**　现有 GraphicsGraph 哪些部分值得保留？以地板纹理热更新为例，先核对执行层和资源管理层能否独立满足要求，再决定是否需要调整图编译、Extract、Material 或 Shader 等边界。用户最后一次选择 A 指的是 Play 期间继续运行，尚未对重构范围投票。

[Inspector M3 完整讨论](./m3-inspector-conversation.md)记录了共享草稿、离开保护和保存规则。[早期 GraphicsGraph 设计对话](./graphics-graph-render-graph-conversation.md)记录了图编译和执行顺序的设计背景。

## 已确认的前提

1. Inspector 异步 Apply，同一对象在各实例中共享锁。点击 Play 时等待影响运行的在途提交与运行时刷新完成，成功后自动启动。
2. Play 期间仍允许编辑和 Apply。对正在使用的纹理，游戏在准备新版本时继续使用旧版本，准备好后在安全帧边界切换。
3. 用户要求将渲染管线重构从 M3 单独拆出。以下阶段编号、模块边界和实现策略都留给下一轮讨论。

## 待选范围与分期

| 选项 | 改动范围 | 需要验证的取舍 |
|---|---|---|
| A　局部调整 | 保留 RenderPipeline 主体，修正缓存键并补刷新与恢复 | 绘制时创建 GPU 资源的耦合能否解决 |
| B　系统性重构 | 保留 GraphicsGraph 核心，拆分资源管理、Pipeline 管理、准备和执行 | 旧图接口能否支持版本切换、就绪通知和资源回收。助手初步推荐 B |
| C　完整架构评估 | 进一步审视图编译、Pass、Extract、材质、多视口、线程和后端 | 哪些扩展对本次目标确有必要，哪些可以后置 |

讨论中提出的分期为 M3.1 渲染管线重构、M3.2 运行时资产刷新、M3.3 Inspector 编辑机制。原[实施计划](../plan/inspector/implementation.md)仍按 M3～M8 组织。新分期尚未写入正式计划。

## 从一个可复现的场景走读

[Demo 场景](../../kairos_engine/src/kairos_game.rs#L196)经由[地板材质](../../res/materials/demo_floor.mat)引用[地板纹理设置](../../res/textures/demo_floor.png.meta)。用这条真实链路讨论以下问题。

| 观察点 | 当前代码与待验证问题 |
|---|---|
| 资源身份和版本 | [加载结果写入](../../kairos_asset/src/server/info.rs#L688)复用资产槽位。[重新加载](../../kairos_asset/src/server.rs#L892)发起后台工作后返回。如何证明回执属于本次 Apply，防止旧任务覆盖新版本？ |
| 依赖和缓存 | 对照 [PipelineKey](../../kairos_graphics/src/render_pipeline.rs#L54) 与 [create_pipeline](../../kairos_graphics/src/render_pipeline.rs#L1180)。哪些输入实际可变，哪些固定？同一 Shader 在不兼容的绑定布局、颜色或深度目标下如何正确匹配？ |
| 准备与执行 | [绘制路径](../../kairos_graphics/src/render_pipeline.rs#L589)按需创建资源，[提交后检查错误](../../kairos_graphics/src/render_pipeline.rs#L565)。如何在发布前确认新版本可用，失败时保留上一版？ |
| 刷新与可见性 | [Extract 收集事件](../../kairos_graphics/src/asset_events.rs)，[渲染缓存失效](../../kairos_graphics/src/render_pipeline.rs#L1110)。如何避免先删后建，保证多个材质和视图在同一帧看到一致版本？ |
| Play 和资源寿命 | [游戏控制](../../kairos_editor_core/src/reduce/game.rs)与[虚拟时钟](../../kairos_editor_app/src/app.rs#L1517)负责运行状态。如何不依赖 Game 视图正在绘制就能判定就绪？如何限制新旧资源共存开销并回收旧版本？ |

**候选验收场景**　仅改采样器、改变尺寸或 Mip、改变绑定兼容性、多个材质共用纹理、未加载与加载中、乱序回执、GPU 创建失败后重试、批量刷新期间的内存峰值。对照[纹理保存与运行时设计](../plan/inspector/texture.md)，这些场景尚未在设备上验证。

## 逐轮对话

沿用 Inspector 讨论的轮次。第 6、7 轮完整保留异步保存、Play 和资源刷新背景，第 8 轮进入重构提案。仅调整 Markdown 标题层级、空白和仓库链接，略去工具调用及输出。最后保留用户的归档要求。

### 第 6 轮　提交尚未完成时进入 Play

#### 用户

异步执行，对象级锁定。但这里一旦是异步感觉会牵扯出很多关联问题，比如我Apply了一个资源，其还在异步当中，此时我点了Editor的Play按钮，那么此时游戏是加载还是不加载这个资源，加载的话加载的就可能是Apply之前的数据。这只是我目前想到的一个点，可能还有很多其他关联问题

#### 助手进度

我先核对一下当前 Play 入口和资源加载、刷新流程，看看 Apply 到哪一步才能保证游戏读到新数据，再把类似的操作一起梳理出来。

#### 助手

确定，**Apply 采用异步执行、对象级锁定。**

你提出的 Play 场景暴露了一个更深层的问题。我们需要在 M3 就考虑整个编辑器的**资产一致性**。

我刚才检查了现有实现，发现这个问题确实存在潜在风险。

- [Game Reducer](../../kairos_editor_core/src/reduce/game.rs) 收到 Play 请求后直接切换运行状态。
- [EditorApp](../../kairos_editor_app/src/app.rs#L1517) 通过控制虚拟时钟启动游戏。即使处于 Stopped 状态，资产加载和渲染仍在运行。
- 渲染管线已经有资产修改后的缓存失效机制，但目前 Play 没有等待资产提交和刷新的机制。

这意味着，即使同步写完磁盘，也可能因为内存中的资源尚未刷新，导致游戏使用旧数据。

##### 一、需要重新定义 Apply 的完成条件

一次 Apply 可能经历以下过程。

```text
修改草稿
    ↓
点击 Apply
    ↓
锁定对象
    ↓
校验与转换
    ↓
持久化成功 ────────── 文件已经是新版本
    ↓
资产数据库更新
    ↓
运行时资源刷新
    ↓
相关缓存失效与重建 ── 游戏可以使用新版本
    ↓
完成
```

这里存在两个重要的完成节点。

| 节点 | 含义 |
|---|---|
| 持久化完成 | 修改已经安全保存，可以清除 Dirty |
| 运行时就绪 | 游戏能够正确使用新版本，可以安全进入 Play |

对于尚未加载的资产，只需确保下一次加载会读取新版本，无需为了 Apply 强制加载所有资源。

##### 二、异步 Apply 可能引发的关联问题

我初步梳理了一下，至少有以下场景需要考虑。

| 操作 | 潜在问题 | 建议策略 |
|---|---|---|
| Play | 游戏读取旧资源 | 等待提交及运行时刷新完成 |
| Build / Export | 打包出旧版本或不一致的资源 | 等待相关资产处理完成 |
| 第二个 Inspector 编辑 | 并发修改同一对象 | 共享对象锁 |
| 修改 Tags | 同时写入同一个 `.meta` | 协调写入顺序 |
| 重命名、移动 | 保存期间目标路径变化 | 暂时禁止操作冲突对象 |
| 删除资产 | 写入过程中目标消失 | 暂时禁止删除 |
| 资产库 Update | 覆盖正在提交的内容 | 检查涉及的资产集合 |
| 资产库 Publish | 发布了尚未完成的版本 | 等待相关提交完成 |
| 文件监听 | 自己的写入被识别为外部修改 | 识别写入版本，合并重复事件 |
| 外部程序修改 | 覆盖外部修改 | 版本校验与冲突处理 |
| 关闭 Inspector | 异步任务失去归属 | 由编辑器继续管理任务 |
| 退出编辑器 | 写入中断或数据损坏 | 等待写入完成 |
| 批量 Apply 部分失败 | 游戏使用新旧混合配置 | 阻止本次自动进入 Play |
| 游戏运行期间 Apply | 运行中的资源发生变化 | 单独定义热更新策略 |
| 依赖资产刷新 | Texture 更新但 Material 仍持有旧缓存 | 传播相关失效事件 |

还有未来的 Undo/Redo、项目切换、重新导入等，都可能遇到类似问题。

##### 三、我建议引入编辑器级的资产操作协调机制

由编辑器统一掌握哪些资产正在提交、哪些已经持久化、哪些正在刷新，以及哪些操作需要等待。

初步划分三个范围。

| 范围 | 典型操作 | 行为 |
|---|---|---|
| 无关操作 | 浏览目录、调整布局、编辑其他资产 | 正常执行 |
| 对象级冲突 | 修改、删除、移动正在提交的资产 | 锁定涉及的对象 |
| 项目级操作 | Play、Build、关闭项目 | 等待所需的资产操作完成 |

这样 Inspector、Project、Asset Library 和未来的其他面板可以遵循同一套规则。

M3 应当确定这些规则，实现共享编辑会话、操作协调和 Play 等现有入口的保护。真实纹理提交与运行时刷新仍可以留给 M7 接入。

##### 四、先确定 Play 的行为

我建议采用以下交互。

```text
用户点击 Play
    │
    ├── 没有待完成的资产操作
    │       └── 正常进入 Play
    │
    └── 存在正在提交或刷新的资产
            └── 显示 Preparing to Play...
                    ├── 全部成功 → 自动进入 Play
                    ├── 出现失败 → 取消启动，展示错误
                    └── 用户取消 → 保持编辑模式
```

等待期间，用户仍然可以取消启动。取消启动不会取消已经开始的资产写入。

对于这个问题，有三个可选方案。

- **A（推荐）**：允许点击 Play，自动等待所有影响运行的资产提交和刷新完成。
- **B**：存在未完成的资产提交时，直接禁用 Play 按钮，并提供原因提示。
- **C**：允许立即进入 Play，使用当前有效版本，后续通过热更新加载新版本。

我推荐 **A**。用户点击 Apply 后紧接着点击 Play，可以确定游戏将使用刚刚提交的配置，也无需手动等待。

至于**尚未点击 Apply 的 Dirty 草稿**，我们下一步单独讨论是否需要在进入 Play 前询问。

**你倾向于哪种 Play 行为？**

### 第 7 轮　Play 期间编辑与运行时刷新

#### 用户

A, 在 Play 进行中，我们也可以在Editor下通过Inspector编辑和Apply，那么运行时资源刷新我需要你细说一下

#### 助手进度

我会沿着一张已在场景里使用的纹理，核对从 Apply、资源重载到下一帧绘制的完整路径，重点看旧句柄、材质缓存、刷新失败和游戏状态怎么处理。

#### 助手

确定，**进入 Play 时自动等待资源处理完成，Play 期间允许通过 Inspector 编辑和 Apply。**

这里我们需要认真设计运行时资源刷新（Runtime Asset Hot Reload）。它会成为整个引擎资源系统的基础能力，未来 Texture、Material、Shader、Mesh、Audio 都会涉及。

我已经检查了目前 KairosEngine 的资产加载、资源事件、渲染缓存和游戏运行机制。现有架构已经具备一部分基础能力。

##### 一、先明确我们希望达到的体验

以当前 Demo 场景中的地板纹理 `demo_floor.png` 为例。

游戏正在运行，球体正在运动，地板使用一张 1024 × 1024 的纹理。

此时用户在 Inspector 中进行以下操作。

| 操作 | Inspector | Game 视图 |
|---|---|---|
| 修改 Max Size 为 512 | 更新草稿及预览 | 仍使用 1024 |
| 修改 Filter Mode | 更新草稿及预览 | 仍使用原来的过滤模式 |
| 点击 Apply | 锁定对象，显示处理状态 | 继续运行，使用旧纹理 |
| 后台转换完成 | 等待资源刷新 | 继续运行 |
| 新资源准备完成 | Apply 完成，解除锁定 | 切换到新纹理 |
| 再次编辑并 Revert | 恢复已保存值 | 保持当前纹理 |

整个过程应当满足：

- 游戏不暂停、不重启。
- 场景中的 Entity 不重新创建。
- 球体的位置、速度、物理状态保持连续。
- Material 不需要用户重新指定纹理。
- 纹理切换过程中不出现临时白图、黑图或丢失。
- 退出 Play 后，已经 Apply 的资产修改仍然保留。

最后一点尤其重要。**Inspector 修改的是项目资产，Play 生命周期不应回滚已提交的项目资产。**

##### 二、KairosEngine 目前已经具备什么能力

当前 Demo 地板的实际资源引用关系如下。

```text
Entity
  │
  └── Handle<Material>
          │
          └── demo_floor.mat
                ├── Handle<ShaderAsset>
                └── Handle<Texture>
                        │
                        └── demo_floor.png
                                └── demo_floor.png.meta
```

目前已经存在以下机制。

| 模块 | 已有能力 |
|---|---|
| [AssetServer](../../kairos_asset/src/server.rs#L892) | 异步重新加载已有资源 |
| [AssetInfos](../../kairos_asset/src/server/info.rs#L688) | 将重新加载的资源写入原有资产槽位 |
| [TextureAssetLoader](../../kairos_graphics/src/texture.rs#L181) | 按 `.meta` 设置重新解码、转换和生成 Mip |
| [GraphicsAssetEvents](../../kairos_graphics/src/asset_events.rs) | 收集资源修改与移除事件 |
| [RenderPipeline](../../kairos_graphics/src/render_pipeline.rs#L1110) | 根据资源变化清除对应渲染缓存 |

这里最有价值的是现有的 Handle 机制。

###### 保持 Handle 不变，替换其指向的资源

```text
刷新前

Material ──→ Handle<Texture> #42 ──→ Texture V1
                                       1024 × 1024

刷新后

Material ──→ Handle<Texture> #42 ──→ Texture V2
                                        512 × 512
```

Material 仍然持有相同的 Handle，Entity 也仍然持有原来的 Material。

通过这个 Handle 访问资源的地方，自然能够获取更新后的 Texture。

因此，绝大多数情况下，我们不需要遍历场景中的所有 Entity，逐个替换其资源引用。

##### 三、我建议的完整运行时刷新流程

以 Texture 为例，可以划分为五个阶段。

```text
                  Inspector Apply
                         │
                  ① 提交与校验
                         │
                  ② 后台资源处理
                         │
                  ③ 持久化配置
                         │
                  ④ 准备运行时资源
                         │
                  ⑤ 帧边界切换
                         │
                    Apply 完成
```

###### ① 提交与校验

点击 Apply 后：

- 固定本次提交的配置快照。
- 锁定该资产。
- 检查源文件、资产身份及配置版本。
- 检查设备支持、纹理格式、采样器和相关依赖的兼容性。

能够提前发现的错误尽量在写盘之前发现。

###### ② 后台资源处理

根据修改的内容决定实际工作量。

| 修改内容 | 建议执行的工作 |
|---|---|
| Filter Mode | 重新创建 Sampler 及相关绑定 |
| Wrap Mode | 重新创建 Sampler 及相关绑定 |
| Anisotropy | 更新采样器 |
| LOD 范围 | 更新采样器，无需重新生成 Mip |
| Max Size | 重新转换图像和生成 Mip |
| Texture Format | 重新转换及上传纹理 |
| Max Mip Level | 重新生成所需的 Mip 数据 |
| Tags | 不触发图形资源刷新 |

这是建议的优化目标。当前 Texture 加载和 GPU 创建流程还没有完全实现这种细粒度更新。

另外，如果 Inspector 预览已经生成了与最终提交配置完全一致的转换结果，我建议在版本、源内容及转换参数都匹配的前提下复用，避免重复计算。

###### ③ 持久化配置

安全写入 `.meta`，保留 GUID、Tags、资产库来源以及其他无关字段。

成功后：

- 更新资产数据库。
- 更新 Inspector 的已保存基线。
- 清除对应 Dirty。
- 更新资源版本。
- 派发运行时刷新请求。

此时可以向用户展示 `Refreshing...`。

###### ④ 准备运行时资源

这是我认为需要重点补强的部分。

我建议采用**新旧资源短暂共存，准备完成后再切换**的方式。

```text
正在使用                         后台准备

Texture V1                      Texture V2
    │                               │
GPU Texture V1                  GPU Texture V2
Sampler V1                      Sampler V2
Bind Group V1                   Bind Group V2
    │                               │
    └── 当前正常渲染                 └── 校验、上传、准备
```

这一阶段游戏继续使用 V1。

V2 根据需要完成：

- CPU 侧资源转换。
- GPU Texture 创建。
- Mip 数据上传。
- Sampler 创建。
- Bind Group 创建。
- 必要的 Pipeline 兼容性检查及重建。

只有相关资源准备成功，才允许进入切换阶段。

这种设计有一定的额外内存开销，尤其在批量更新大纹理时，因此需要限制并发转换、上传数量以及临时资源占用。

###### ⑤ 在帧边界切换

假设游戏正在运行第 100 帧。

```text
Frame 100    使用 V1
Frame 101    使用 V1    后台转换
Frame 102    使用 V1    GPU 资源准备
Frame 103    使用 V1    新版本准备完成
──────────────────────────────────
             发布 V2
──────────────────────────────────
Frame 104    使用 V2
Frame 105    使用 V2
```

同一帧内使用一致的资源版本，避免同一张纹理在不同绘制阶段出现新旧版本混用。

旧 GPU 资源在不再被已提交的渲染工作引用后释放。

整个过程不需要停止游戏逻辑。

##### 四、依赖资源如何刷新

这里需要区分两种依赖关系。

###### 1. 引用依赖

例如多个 Material 共用一张 Texture。

```text
Material A ──┐
Material B ──┼──→ Texture
Material C ──┘
```

修改 Texture 后，三个 Material 应当自动使用新纹理。

通常无需重新加载三个 `.mat` 文件，也无需修改 Material 的配置。更新 Texture 以及受影响的渲染绑定即可。

###### 2. 由资源生成的派生数据

例如：

```text
Texture Format
      ↓
Texture Sample Type
      ↓
Bind Group Layout
      ↓
Render Pipeline
```

某些纹理格式变化会导致采样类型、过滤能力等发生变化，原有 Pipeline 可能已经不兼容。

这时仅仅替换 Texture 就不够了，还需要重新匹配或创建兼容的 Pipeline。

**当前代码在这里确实存在需要补强的地方。**

目前的 [PipelineKey](../../kairos_graphics/src/render_pipeline.rs#L54) 只包含 Shader 和 RenderState，尚未包含纹理绑定布局信息。

另外，当前渲染管线收到 Texture Modified 事件后，会直接移除对应的 Texture Cache，在后续绘制中按需重新创建。它还不能保证新资源创建失败时继续使用旧版本。

这些都需要在正式接入 Texture Apply 时解决。

##### 五、如果刷新失败怎么办？

我建议明确区分以下几种情况。

| 失败阶段 | 磁盘 | 游戏运行时 | Inspector |
|---|---|---|---|
| 配置校验失败 | 旧版本 | 旧版本 | 保留草稿及错误 |
| 图像转换失败 | 旧版本 | 旧版本 | 保留草稿及错误 |
| 写盘失败 | 旧版本或待核实 | 旧版本 | 保留草稿，核实后重试 |
| 写盘成功，资源重载失败 | 新版本 | 保留旧版本 | 提示刷新失败 |
| GPU 资源创建失败 | 新版本 | 保留旧版本 | 提示刷新失败 |
| 全部成功 | 新版本 | 新版本 | 恢复正常 |

例如出现 GPU 刷新失败，Inspector 可以显示：

```text
┌────────────────────────────────────────┐
│ ⚠ Runtime Refresh Failed              │
│                                        │
│ 资产已保存，但运行时仍在使用上一版本。    │
│ 当前设备不支持该纹理格式。               │
│                                        │
│ [View Details]         [Retry Refresh] │
└────────────────────────────────────────┘
```

这种情况下：

- 当前游戏继续运行。
- 不自动回滚磁盘文件。
- 不重复执行已经成功的写盘操作。
- 可以修改配置重新 Apply。
- 可以单独重试运行时刷新。
- 下次进入 Play 前需要解决该刷新失败。

如果用户关闭 Inspector，错误也应该保留在编辑器全局诊断中。

##### 六、并非所有资产都需要立即刷新

假设项目有一万张纹理，当前场景只使用其中二十张。

用户修改了一张尚未被加载的纹理。

我建议按以下规则处理。

| 资产当前状态 | Apply 后行为 |
|---|---|
| 尚未加载 | 更新持久化配置，保证下次加载使用新版本 |
| 正在加载 | 使旧加载结果失效，使用新版本继续加载 |
| 已加载，尚未使用 GPU | 更新运行时资产，标记旧缓存失效 |
| 正在渲染 | 准备新资源，在帧边界完成切换 |
| 已经卸载 | 无需重新加载 |

这样可以避免在 Inspector 中修改资源时，无意间把大量无关资产加载到内存。

同时，必须保证较早的异步加载任务不能在稍后完成时覆盖新版本。

##### 七、不同资源类型的热更新策略

虽然当前主要做 Texture Inspector，但机制需要考虑未来扩展。

| 资源类型 | 建议的运行时刷新方式 |
|---|---|
| Texture | 替换纹理、采样器及相关绑定 |
| Material | 更新材质参数、纹理引用及必要的 Pipeline |
| Shader | 重新编译，成功后切换相关 Pipeline |
| Mesh | 更新顶点、索引缓冲区和包围盒 |
| Audio | 根据播放策略决定当前声音是否切换 |
| Script | 后续单独设计热重载及运行状态保留 |
| Physics Asset | 在安全的物理更新边界重新构建相关数据 |

不同资源对游戏运行状态的影响差异很大。M3 可以统一管理提交、刷新、失败和等待机制，具体刷新策略由各资源系统负责。

##### 八、这对 M3 的影响

我建议调整 M3 的设计范围。

| 里程碑 | 负责内容 |
|---|---|
| **M3** | 共享编辑会话、对象锁、异步提交状态、运行时刷新状态、Play 等待、失败恢复及操作协调 |
| **M4** | Texture 转换规则、格式校验、采样和 Pipeline 兼容性 |
| **M5～M6** | Texture 表单、批量编辑、隔离预览 |
| **M7** | 真实持久化、运行时资源热更新、GPU 资源切换与依赖刷新 |
| **M8** | 游戏运行中的完整交互和性能回归 |

M3 可以通过内存资产和模拟异步结果验证整套状态流转，避免提前实现具体纹理业务。

---

##### 接下来需要确定的一个关键问题

**Play 期间 Apply，是否允许游戏在资源准备期间继续运行？**

有三种方案。

| 方案 | Apply 期间 | 准备完成后 |
|---|---|---|
| **A（推荐）** | 游戏继续运行，使用旧资源 | 在安全的帧边界切换新资源 |
| B | 自动暂停游戏，编辑器保持响应 | 刷新完成后自动恢复游戏 |
| C | 暂停游戏，编辑器保持响应 | 刷新完成后由用户手动恢复游戏 |

我推荐 **A**，尤其是 Texture、Material、Shader 这类视觉资源。用户可以一边观察动态场景，一边调整资产，直接看到修改效果。

涉及物理结构、脚本状态等无法保证安全热更新的资源，未来再为其单独定义暂停或重启策略。

你觉得这个方向如何？

### 第 8 轮　从 M3 拆出渲染管线重构

#### 用户

A, 对于Texture这一块的资源修改会牵扯到我们渲染管线相关内容(如Pipeline对象的重建等)，而老版渲染管线在资源刷新这块我一直觉得做的不够好，所以我觉得我们需要把M3拆一下，拆出一个渲染管线重构的部分

#### 助手进度

我先看一下旧管线的缓存、资源更新和绘制职责，再对照已有的渲染架构设计，给出 M3 的拆分建议和独立验收条件。

#### 助手

我认为有必要拆，而且建议把**渲染管线重构作为一个独立的里程碑**，有独立的需求分析、架构设计和验收标准。

刚才重新检查了现有渲染管线，发现资源刷新涉及的问题比 Texture Inspector 本身更广。

##### 一、现有渲染管线的问题

目前的 [render_pipeline.rs](../../kairos_graphics/src/render_pipeline.rs) 集中了大量职责。

```text
RenderPipeline
├── Device / Queue / Surface 管理
├── GraphicsGraph 执行
├── Attachment 创建与管理
├── RenderPass 处理
├── Shader Module 创建
├── Render Pipeline 创建与缓存
├── Texture 创建、上传与缓存
├── Mesh Buffer 创建与缓存
├── Bind Group 创建与缓存
├── 资产修改事件处理
├── 渲染错误处理
└── GPU 命令提交与 Present
```

其中有几个值得系统性重构的问题。

###### 1. Pipeline 缓存的正确性

目前的 `PipelineKey` 只有两个字段。

```rust
struct PipelineKey {
    shader: Option<AssetId<ShaderAsset>>,
    render_state: RenderState,
}
```

但实际创建 Pipeline 时还依赖：

- Bind Group Layout
- Vertex Buffer Layout
- Render Target Format
- Depth Stencil State
- Shader 的实际版本

现有 Key 无法完整表达这些差异，存在错误复用 Pipeline 的风险。

###### 2. 资源刷新过于粗粒度

目前收到资源修改事件后，主要采用删除缓存、下次绘制重新创建的方式。

| 资源变化 | 当前处理 |
|---|---|
| Texture Modified | 移除 Texture Cache |
| Shader Modified | 移除相关 Pipeline |
| Mesh Modified | 移除 Mesh Buffer |
| Material Modified | 清除相关错误状态及未就绪记录 |

缺少对具体变化内容的识别，以及派生 GPU 资源之间的依赖管理。

###### 3. GPU 资源创建与绘制耦合

目前在 `handle_render_pass_node` 中存在：

- 查找资产
- 判断资源是否就绪
- 创建 Texture
- 创建 Bind Group
- 创建 Pipeline
- 创建 Mesh Buffer
- 组织 Draw Call
- 执行绘制

这会使资源首次加载、热更新和 Pipeline 编译直接影响绘制路径，也增加了控制单帧工作量的难度。

###### 4. 缺少可靠的新旧版本切换

现有流程更接近：

```text
移除旧缓存 → 创建新资源 → 尝试绘制 → 处理错误
```

我们希望实现：

```text
保留旧资源 → 准备新资源 → 验证成功 → 帧边界切换
                              ↓
                           失败保留旧版本
```

###### 5. 运行时缺少明确的资源就绪反馈

Inspector 需要知道一次 Apply 对应的资源是否真正完成刷新。目前 `AssetServer::reload()` 发起后台任务后直接返回，也没有完整覆盖 GPU 准备结果的版本化回执。

这会影响 Play 等待、刷新失败重试以及批量提交。

---

##### 二、建议重新拆分 M3

我建议拆成三个可以独立设计和验证的阶段。

| 里程碑 | 名称 | 核心目标 |
|---|---|---|
| **M3.1** | 渲染管线重构 | GPU 资源管理、Pipeline 缓存、渲染准备与执行分离 |
| **M3.2** | 运行时资产刷新 | 资源版本、依赖更新、异步准备、帧边界切换、失败恢复 |
| **M3.3** | Inspector 编辑机制 | 共享编辑、对象锁、Apply/Revert、离开保护、Play 协调、Widget |

整体执行顺序调整为：

```text
M0～M2  Inspector 基础能力             ✓
   │
M3 前置重构                            ✓
   │
M3.1    渲染管线重构
   │
M3.2    运行时资产刷新
   │
M3.3    Inspector 编辑机制
   │
M4      Texture 设置与转换
   │
M5      Texture Inspector 表单
   │
M6      Texture Preview
   │
M7      真实提交与运行时集成
   │
M8      完整回归
```

M3.1 和 M3.2 可以直接使用现有 Demo 资源验证，无需等待 Texture Inspector 实现。

##### 三、M3.1 的初步重构方向

我初步考虑将渲染相关职责拆分为以下几个部分。具体模块和命名暂时不定。

```text
                         Renderer
                            │
          ┌─────────────────┼─────────────────┐
          │                 │                 │
    GPU Resource       Pipeline          Render Graph
     Management        Management         Execution
          │                 │                 │
      Texture          Shader Module      Attachment
      Sampler          Pipeline Layout    Render Pass
      Buffer           Render Pipeline    Draw Call
      Bind Group       Pipeline Cache     Command
          │                 │                 │
          └─────────────────┼─────────────────┘
                            │
                      Device / Queue
```

期望达到的效果：

- GPU 资源拥有清晰的生命周期。
- Pipeline 可以正确复用、按需创建和失效。
- Texture 数据、Sampler、Bind Group 可以独立更新。
- 资产变化能够准确定位受影响的渲染资源。
- 绘制阶段尽量只消费已经准备好的资源。
- 新资源创建失败时，保留上一份有效资源。
- 渲染系统可以向外部提供明确的资源状态。
- 后续能够支持动态材质属性、多纹理和 Shader 热更新。

---

##### 四、先确定渲染管线重构的规模

这是我们接下来最需要对齐的事情。

###### 方案 A：局部重构

保留目前的 RenderPipeline 主体结构。

- 修正 PipelineKey。
- 拆分现有缓存。
- 补充资源刷新机制。
- 完善失败恢复。

改动相对较小，但现有职责耦合仍然存在。

###### 方案 B：系统性重构（我推荐）

保留现有 GraphicsGraph 的核心设计，重新设计渲染执行层与资源管理层。

- GPU Resource Management
- Pipeline Management
- Render Preparation
- Render Execution
- Resource Invalidation
- Resource Lifetime
- Hot Reload

同时重新审视渲染缓存、依赖关系、错误处理和资源准备机制。

###### 方案 C：完整重构渲染架构

包含方案 B，并进一步重新评估：

- GraphicsGraph 的节点和编译机制
- Render Pass 抽象
- Render World 与 Extract
- Material 与 Shader 架构
- GPU 资源池
- 多视口渲染
- 多线程渲染准备
- 渲染后端抽象

这将成为一次更完整的引擎架构升级。

---

我目前倾向于 **B**。现有 GraphicsGraph 已经有独立的图结构和命令组织机制，当前发现的问题主要集中在资源管理、Pipeline 管理及执行层。不过，如果你对 GraphicsGraph 本身也有较多不满意的地方，我们可以直接从 C 的范围开始重新审视。

**你心目中的渲染管线重构更接近 B 还是 C？**

### 归档与后续讨论

#### 用户

那我们先把之前关于Inspector的讨论完整的保存为文档，以便后续我们可以回到讨论
把这部分渲染管线的讨论也完整保存为文档，我们在新的对话里进行详细讨论
