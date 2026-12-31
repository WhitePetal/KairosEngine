# AssetSystem 扩展：运行时表示、Handle 与驻留

2026-12-31 · 源码基线 `ddf23cc2` · [渲染管线重构](./render-pipeline-refactor-conversation.md) · [Inspector 与运行时刷新的前提](./m3-render-pipeline-conversation.md)

**当前判断：可以进入详细设计和分阶段实施。** 建议先验证一张纹理能否共享资产身份、按表示独立保活，并在保留 GPU 纹理的同时释放 CPU 像素。用户将在新对话决定何时开始实现。本次只整理文档。

## 已选方向

| 讨论轮次 | 选择 | 对设计的影响 |
| --- | --- | --- |
| [第 12 轮](#turn-12) | 深入讨论通用方案 C，保留 Graphics 内部的 RenderAssets 方案 B 作为备选 | 通用存储与引用机制放在 `kairos_asset`。GPU 上传、布局兼容性和设备回收留给 `kairos_graphics`。 |
| [第 13 轮](#turn-13) | 倾向 C-B，共享来源身份 | `TexturePixels`、`GpuTexture` 都以 `AssetId<Texture>` 寻址，无须第二个项目 GUID。 |
| [第 14 轮](#turn-14) | C，混合建模 | Texture、Mesh 可以将大块数据拆成独立表示。轻量资产可继续直接存放在 `Assets<T>`。上传时读取像素，不要求上传后持续持有像素。 |
| [第 15 轮](#turn-15) | C，分层驻留 | 类型默认策略、资产配置、实际强引用和运行环境共同决定回收。Inspector 持有对应表示的强句柄，无须额外调用 request/release。 |
| [第 16 轮](#turn-16) | B，Asset 与 AssetView 共用底层抽象 | 共享存储和引用机制，分别跟踪各表示的使用需求。尽量统一 Handle 的使用体验，具体 Rust 类型签名留待验证。 |

## 从哪条路径开始

用[地板材质](../../res/materials/demo_floor.mat)与[地板纹理](../../res/textures/demo_floor.png.meta)作验证。Material 保留逻辑引用，上传任务和 Inspector 各自持有像素表示。两者都释放后，符合策略的像素可被驱逐。旧帧持有的 GPU 数据仍须有效。

### 现有代码与设计边界

1. **身份与版本。** [AssetIndex](../../kairos_asset/src/index.rs#L90) 在槽位复用时递增 generation。[同槽覆盖](../../kairos_asset/src/assets.rs#L99)保留身份并[发送 Modified](../../kairos_asset/src/assets.rs#L339)。[ADR 0005](../adr/0005-kairos-asset-rewrite-strategy-and-deviations.md#L48) 记录了旧版 modify_count 的移除。要区分异步请求、已接受内容及已发布表示。仅在加载结果落地时编号无法识别迟到的旧任务。
2. **借用、需求与版本保活。** [Handle](../../kairos_asset/src/handle.rs#L190) 的强引用与 [DropEvent](../../kairos_asset/src/handle.rs#L103)、[track_assets](../../kairos_asset/src/assets.rs#L483) 配合。短期 get 只借用。长期持有表示的强句柄意味着需要这份表示。在途任务与帧还要保留当时取得的具体版本。避免存储自持强引用导致资源无法回收。
3. **驱逐与内容修改。** 当前 [Texture](../../kairos_graphics/src/texture.rs#L96) 内嵌像素，[绘制代码](../../kairos_graphics/src/render_pipeline.rs#L790)在查询 GPU 缓存前先取 CPU Texture。[移除整个值](../../kairos_asset/src/assets.rs#L426)会触发[清理 GPU 缓存](../../kairos_graphics/src/render_pipeline.rs#L1126)。单独驱逐或重新获取同版像素应保留 GPU 表示。不可重建数据需要保留或具备明确的恢复路径。

### 建议的首轮验证

先在 `kairos_asset` 内用最小测试类型验证[注册](../../kairos_asset/src/install.rs#L440)、[依赖访问](../../kairos_asset/src/asset.rs#L29)、类型擦除和 Drop，再接入真实 Texture。以下为验收建议，尚未排定实施里程碑。

| 场景 | 可观察的结果 |
| --- | --- |
| 材质保持逻辑引用，上传任务释放像素引用 | 策略允许时可以驱逐像素，资产身份和已发布 GPU 表示仍有效。 |
| Inspector 与上传任务同时使用像素 | 任一像素强引用仍在时不得驱逐。处理最后一次 Drop 前重新获取也应保留。 |
| Inspector 再次打开 | 按需恢复同版像素，继续复用 GPU 表示。 |
| 旧帧在途，连续更新或更新失败 | 旧帧仍能读完原版本。过期结果和失败更新不能破坏已发布版本。 |
| 最后一个消费者退出，槽位重新分配 | 旧资产最终能回收。过期身份或迟到结果不能命中新资产。 |

**待验证的接口**包括 Handle 如何关联来源类型并兼容现有调用方、Loader 如何交付初始像素、内容版本如何分配、同版数据如何恢复、依赖变化如何传播。延迟驱逐、内存预算、多设备特化可以后置。

**与渲染侧的交接。** 资产侧提供可识别版本的结果，渲染侧决定哪一帧开始使用新版本并负责设备相关回收。刷新成功的判断不能依赖 [Game 面板](../../kairos_editor_app/src/game_view.rs#L78)恰好可见。完整渲染架构的讨论入口见[第 17 轮复核](./render-pipeline-refactor-conversation.md#turn-17)。

## 逐轮对话

[11 资产复用](#turn-11) · [12 通用表示](#turn-12) · [13 版本与像素](#turn-13) · [14 驻留](#turn-14) · [15 句柄](#turn-15) · [16 共享抽象](#turn-16)

沿用[前篇](./m3-render-pipeline-conversation.md)轮次。第 11～13 轮的提问和引言在两篇中保留，答复按原章节分列并互链。以下保留方案演变与未采纳的示例，结论以上文为准。

<a id="turn-11"></a>

### 第 11 轮　同一 World 的并行能力与 AssetSystem 复用

> 本篇收录第 2～3 节和末尾的资产方案比较。同轮的第 1、4～6 节见[渲染管线重构](./render-pipeline-refactor-conversation.md#turn-11)。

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

#### 二、GPU 侧能不能和 CPU 侧共用 AssetSystem？

**可以，而且我认为值得优先尝试。**

看完当前 AssetSystem 的实现之后，我觉得我们已经拥有不少可以直接复用的能力。

##### 2.1 当前 AssetSystem 已经支持运行时资产

当前 [Asset Trait](../../kairos_asset/src/asset.rs#L29) 的定义是：

```rust
pub trait Asset:
    FileFamily
    + VisitAssetDependencies
    + Send
    + Sync
    + 'static
{}
```

并且已经支持：

```rust
#[file_family(internal)]
```

用于声明不直接对应磁盘文件的运行时资产。

例如现有的 [AudioExt](../../kairos_audio/src/audio_ext.rs#L31)。

同时，[Assets<T>](../../kairos_asset/src/assets.rs#L234) 还支持：

- 类型化存储。
- 运行时添加资产。
- Handle 引用计数。
- AssetId。
- 预留 Handle。
- 资产修改事件。
- 资产移除事件。
- 生命周期跟踪。
- ECS Resource 集成。

从这些条件来看，对于满足 `Send + Sync` 等约束的 GPU 对象，我们完全可以考虑这样的设计。

```rust
#[file_family(internal)]
impl Asset for GpuTexture {}

#[file_family(internal)]
impl Asset for GpuMesh {}

#[file_family(internal)]
impl Asset for GpuShader {}
```

这样就可以获得：

```rust
Assets<Texture>
Assets<GpuTexture>

Assets<Mesh>
Assets<GpuMesh>

Assets<ShaderAsset>
Assets<GpuShader>
```

它们全部存储在同一个 ECS World 中。

不需要再从头实现一套 GPU 资产存储基础设施。

##### 2.2 CPU Asset 和 GPU Asset 的关系应该是什么？

这里有一个需要仔细设计的地方。

一张 CPU 纹理和一张 GPU 纹理虽然来源相同，但拥有不同的数据和生命周期。

```text
Texture
├── Width
├── Height
├── Format
├── PixelData
├── Mipmaps
└── SamplerSettings

GpuTexture
├── wgpu::Texture
├── wgpu::TextureView
└── 其他 GPU 相关信息
```

CPU 纹理可以已经加载完成，而 GPU 纹理还没有创建。

也可能 CPU 纹理已经更新，而 GPU 仍然使用旧版本。

因此我建议：

**共用 AssetSystem，分别定义 CPU 和 GPU 资产类型，并明确两者之间的派生关系。**

这里有两种值得讨论的实现路线。

###### 方案 A：GPU 资源也直接使用 Assets<T>

```text
Assets<Texture>
    │
    │ AssetEvent<Texture>
    ↓
prepare_texture_system
    │
    ↓
Assets<GpuTexture>
```

通过额外的映射记录来源资产和 GPU 资产的关系。

```rust
AssetId<Texture> → Handle<GpuTexture>
```

优点：

- 可以直接复用现有的 AssetSystem。
- GPU 资产同样拥有类型化 Handle。
- 能利用现有的引用计数和移除机制。
- 无对应 CPU 文件的运行时 GPU 资产也可以统一表达。
- 不同 GPU 资产之间可以通过 Handle 引用。

缺点：

- CPU 和 GPU 资产分别拥有自己的 AssetId。
- 需要额外维护映射关系。
- 需要处理两套 Handle 的生命周期。
- 必须避免映射持有强引用导致资产无法释放。
- AssetServer 的文件加载和就绪语义不完全适用于 GPU 派生资源。

###### 方案 B：复用 AssetSystem 的身份，建立类型化的派生资产存储

例如：

```rust
#[derive(Resource)]
pub struct RenderAssets<A: RenderAsset> {
    // 以来源资产的 AssetId 为索引
}
```

定义一个描述 CPU 资产如何生成渲染资产的 Trait。

概念上类似：

```rust
pub trait RenderAsset {
    type Source: Asset;
    type Param: SystemParam;

    fn prepare(
        source: &Self::Source,
        // 通过 ECS 获取准备所需的参数
    ) -> Result<Self, PrepareError>
    where
        Self: Sized;
}
```

然后得到：

```rust
RenderAssets<GpuTexture>
RenderAssets<GpuMesh>
RenderAssets<GpuShader>
```

访问时直接使用来源资产 ID。

```rust
gpu_textures.get(texture.id())
```

关系如下：

```text
Assets<Texture>
       │
       │ AssetId<Texture>
       │
       ├───────────────┐
       ↓               ↓
    Texture        GpuTexture
    CPU 数据        GPU 表示
```

优点：

- CPU 和 GPU 表示共享逻辑资产身份。
- 无需额外的 GPU Handle 映射。
- 容易表达 GPU 资源是 CPU 资产的派生结果。
- 容易处理来源变更、移除和版本切换。
- 可以针对 GPU 生命周期定制存储策略。

缺点：

- 需要新增一小套派生资产存储机制。
- 对于完全独立的 GPU 资源，需要另外考虑其身份来源。

###### 两种方案对比

| 能力 | 方案 A | 方案 B |
|---|---|---|
| 直接复用 Assets 存储 | ✅ | 部分复用基础能力 |
| 复用已有 AssetId | 需要映射 | ✅ |
| 复用 Handle 生命周期 | ✅ | 跟随来源资产 |
| GPU 独立资产 | 自然支持 | 需要额外设计 |
| CPU → GPU 派生关系 | 需要维护 | 天然表达 |
| GPU 多版本并存 | 需要设计 | 需要设计 |
| GPU 特有的就绪状态 | 需要设计 | 需要设计 |
| 类型化 ECS 访问 | ✅ | ✅ |

**我目前更倾向于方案 B 作为普通渲染资产的默认方式，同时保留方案 A 的能力。**

不过，我也认为值得进一步讨论，能否直接扩展现有 AssetSystem，使其拥有通用的派生资产能力，从而让渲染模块连独立的派生资产存储基础设施都不需要重复实现。

这个方向很符合你刚才提出的思路。

##### 2.3 共用 AssetSystem 之后，热更新问题是否自然解决？

还不能完全解决。

有三个概念仍然需要明确区分。

| 概念 | 含义 |
|---|---|
| AssetId | 这是哪个资产 |
| Asset Revision | 这是该资产的哪一次内容修改 |
| GPU Resident Revision | 当前可供渲染使用的是哪一个版本 |

当前 AssetId 中的 generation 主要用于区分被回收后重新分配的资产槽位。

它并没有表达同一个资产被连续修改了多少次。

例如：

```text
AssetId<Texture> = 100

CPU Revision = 5
GPU Revision = 4
```

此时第 5 版已经加载完成，第 4 版仍然在参与渲染。

这恰好就是我们之前确定需要支持的行为。

无论最后采用哪种存储方案，都需要具备类似的状态表达能力，并且将加载回执与对应的修改请求关联起来。

---

#### 三、关于 ResourceManagement 和 PipelineManagement

我认同你对这里的担忧。

之前我使用 Management 是为了描述一组职责，但如果最终落实成这样的设计：

```rust
struct GpuResourceManager {
    textures: HashMap<...>,
    meshes: HashMap<...>,
    shaders: HashMap<...>,
    buffers: HashMap<...>,
    samplers: HashMap<...>,
    bind_groups: HashMap<...>,
}
```

然后再提供大量成员方法：

```rust
manager.create_texture();
manager.update_mesh();
manager.remove_shader();
manager.prepare_material();
manager.invalidate_cache();
manager.collect_garbage();
```

那么确实很可能只是把现在的超级 RenderPipeline 拆成几个稍小的超级 Manager。

而且这会直接削弱 ECS 的并行能力。

##### 3.1 超级 Manager 对 ECS 并行的影响

假设我们写出：

```rust
fn prepare_mesh(
    mut resources: ResMut<GpuResourceManager>,
)

fn prepare_texture(
    mut resources: ResMut<GpuResourceManager>,
)

fn prepare_shader(
    mut resources: ResMut<GpuResourceManager>,
)
```

即使三个系统内部访问的是完全不同的 HashMap，ECS 看到的仍然是：

```text
ResMut<GpuResourceManager>
ResMut<GpuResourceManager>
ResMut<GpuResourceManager>
```

三个系统存在写入冲突，无法并行调度。

如果我们采用类型化的资源设计：

```rust
fn prepare_mesh(
    meshes: Res<Assets<Mesh>>,
    mut gpu_meshes: ResMut<RenderAssets<GpuMesh>>,
)

fn prepare_texture(
    textures: Res<Assets<Texture>>,
    mut gpu_textures: ResMut<RenderAssets<GpuTexture>>,
)

fn prepare_shader(
    shaders: Res<Assets<ShaderAsset>>,
    mut gpu_shaders: ResMut<RenderAssets<GpuShader>>,
)
```

ECS 就能自然地识别它们之间的独立性。

这也正是为什么我认为应该参考现有的 AssetSystem 和 ECS。

##### 3.2 参考 AssetSystem 的模块组织方式

当前 AssetSystem 的设计有一个我比较喜欢的地方。

通过：

```rust
world.init_asset::<Texture>();
```

就可以为一个资产类型注册对应的：

- 存储。
- 消息。
- 生命周期跟踪系统。
- 事件分发系统。

具体可以参考 [AssetWorldExt::init_asset](../../kairos_asset/src/install.rs#L440)。

渲染模块可以采用类似的组织方式。

例如未来可能提供：

```rust
world.init_render_asset::<GpuTexture>();
world.init_render_asset::<GpuMesh>();
world.init_render_asset::<GpuShader>();
world.init_render_asset::<GpuMaterial>();
```

注册时自动安装对应的：

```text
RenderAssets<T>
Prepare 系统
来源资产变更监听
依赖处理
就绪状态
移除与回收系统
```

开发者扩展一个新的渲染资产类型时，只需要实现对应 Trait 并进行注册。

不需要修改某个中心化 Manager 的结构体和大量分支逻辑。

我认为这是一个非常值得深入设计的方向。

---

> 同轮第 4～6 节讨论 Pipeline 和 ECS 架构。下面接续资产方案比较。

我建议我们接下来先确定 **GPU 资产与 AssetSystem 的关系**，因为它会直接影响后续的 Material、Shader、Pipeline、资源刷新以及 GraphicsGraph 的设计。

目前我认为有三个选择。

- **A：直接使用现有 `Assets<T>`。** GPU 资源也是一种独立的运行时资产，拥有自己的 Handle 和 AssetId。
- **B：在 `kairos_graphics` 中实现 `RenderAssets<T>`。** GPU 资产作为 CPU 资产的派生表示，共享来源资产身份。
- **C：在 `kairos_asset` 中建立通用的派生资产机制。** GPU 资产通过这套通用机制实现，未来音频、物理、脚本等模块如果存在类似的运行时派生需求，也能够复用。

我个人认为 **C 最值得我们深入讨论，B 是更容易控制实施范围的选择**。C 是否值得引入，取决于我们能否提炼出真正通用的派生关系，同时让 `kairos_asset` 完全不需要了解 GPU 和渲染相关概念。

<a id="turn-12"></a>

### 第 12 轮　跨帧并行与通用运行时表示

> 本篇收录第 2～10 节。同轮的第 1 节见[渲染管线重构](./render-pipeline-refactor-conversation.md#turn-12)。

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

#### 二、方案 C：通用的运行时资产派生机制

我重新阅读了当前 `kairos_asset` 的设计，包括它的领域术语文档。

其中已经有一个很值得注意的概念。

[Asset CONTEXT.md](../../kairos_asset/CONTEXT.md) 中定义了 **Runtime view（运行时表示）**。

它允许同一个项目资产在不同的运行时存储中拥有多种表示，这些表示不需要拥有独立的项目 GUID。

这个概念和我们现在讨论的 GPU 资产非常接近。

例如：

```text
demo_floor.png
      │
      │ AssetRef
      ▼
   Texture
      │
      ├── GpuTexture
      ├── Thumbnail
      ├── TextureStatistics
      └── 其他运行时表示
```

一份 Mesh 同样可以产生多个运行时表示。

```text
Mesh
 ├── GpuMesh
 ├── WireframeMesh
 ├── CollisionShape
 ├── AccelerationStructure
 └── MeshStatistics
```

音频也可能存在类似需求。

```text
AudioAsset
 ├── Waveform
 ├── Spectrum
 └── PlaybackData
```

这些是可能的派生场景，并不代表当前所有模块都已经按照这种方式实现。

它们的共同点是：

1. 存在明确的来源资产。
2. 派生结果由来源资产及其他输入计算得到。
3. 派生结果通常可以重新构建。
4. 来源资产发生变化时，派生结果可能需要更新。
5. 来源资产被移除时，需要重新评估派生结果的生命周期。
6. 不同消费者可能需要不同的派生结果。

这些能力本身具有通用性。

---

#### 三、AssetSystem 现在已经有哪些类似能力？

在设计新的抽象之前，需要先确定现有能力是否可以复用。

目前 `kairos_asset` 已经存在以下几个主要机制。

| 机制 | 当前职责 |
|---|---|
| AssetLoader | 从文件或数据源加载运行时资产 |
| Assets<T> | 存储已加载的运行时资产 |
| AssetServer | 加载请求、状态和依赖管理 |
| AssetEvent | 传播资产变化 |
| AssetChanged | ECS 中查询发生变化的资产 |
| AssetProcessor | 将源文件加工为处理后的产物 |
| AssetTransformer | 在处理过程中将一种资产转换为另一种 |
| AssetSaver | 将资产写入输出数据 |

其中最容易让人产生疑问的是 AssetTransformer。

既然已经有资产转换机制，能否直接用它生成 GPU 资产？

我检查了当前的 [AssetTransformer](../../kairos_asset/src/processor/transformer.rs#L29) 和 [Process](../../kairos_asset/src/processor/process.rs#L43)。

现有设计主要服务于：

```text
Source File
    ↓
AssetLoader
    ↓
AssetTransformer
    ↓
AssetSaver
    ↓
Processed Product
```

它与 GPU 运行时派生有明显区别。

| 对比项 | AssetProcessor | 运行时派生机制 |
|---|---|---|
| 输入 | 源文件及处理配置 | 已加载的资产及运行时依赖 |
| 输出 | 可保存、可再次加载的产物 | 内存或设备中的运行时对象 |
| 执行时机 | 资产加工、构建 | 游戏或编辑器运行期间 |
| 执行环境 | IO Task Pool 等 | ECS System、计算任务、设备线程等 |
| 持久化 | 通常需要 | 通常不需要 |
| 生命周期 | 产物有效期 | 来源、消费者及运行环境决定 |
| 外部依赖 | 加工环境 | GPU Device、物理环境等 |
| 版本切换 | 文件和产物更新 | 可能要求安全边界切换 |

所以我暂时不建议直接扩展 AssetProcessor 来承担 GPU 资源创建。

可以复用它的部分设计经验，但运行时派生应该拥有独立的语义。

---

#### 四、C 的核心设计应该是什么？

我认为通用派生机制至少要解决以下六个问题。

| 问题 | 对应能力 |
|---|---|
| 从什么资产派生？ | 来源关系 |
| 如何派生？ | Trait 与 System |
| 派生结果放在哪里？ | 类型化存储 |
| 什么时候派生？ | 请求与调度 |
| 什么时候需要重新派生？ | 版本与依赖 |
| 什么时候可以使用和释放？ | 发布与生命周期 |

我们逐个讨论。

##### 4.1 来源关系

最简单的设计是规定一个派生类型拥有一个主要来源类型。

例如下面的概念接口。

```rust
pub trait AssetView: Send + Sync + 'static {
    type Source: Asset;
}
```

渲染模块可以实现：

```rust
impl AssetView for GpuTexture {
    type Source = Texture;
}

impl AssetView for GpuMesh {
    type Source = Mesh;
}

impl AssetView for GpuShader {
    type Source = ShaderAsset;
}
```

其他模块也可以实现：

```rust
impl AssetView for CollisionShape {
    type Source = Mesh;
}
```

这里的 `AssetView` 是暂定名称，沿用项目中现有 Runtime view 的概念。

值得注意的是，`AssetView` 初期不一定需要继承 `Asset`。

因为它可以直接依附于来源资产的身份，未必需要：

- 独立的项目 GUID。
- 文件类型声明。
- 独立的 AssetLoader。
- 独立的 AssetServer 加载任务。
- 独立的来源路径。

这部分仍然需要我们决定。

##### 4.2 类型化存储

参考现有 `Assets<T>` 的组织形式。

```rust
#[derive(Resource)]
pub struct AssetViews<V: AssetView> {
    // 内部存储
}
```

注册之后，World 中可以同时存在：

```rust
Assets<Texture>
AssetViews<GpuTexture>
AssetViews<TextureThumbnail>

Assets<Mesh>
AssetViews<GpuMesh>
AssetViews<CollisionShape>
```

访问方式可能是：

```rust
fn draw_meshes(
    meshes: Res<AssetViews<GpuMesh>>,
    textures: Res<AssetViews<GpuTexture>>,
) {
    let mesh = meshes.get(mesh_id);
    let texture = textures.get(texture_id);
}
```

这里的 `mesh_id` 依然是 `AssetId<Mesh>`。

`texture_id` 依然是 `AssetId<Texture>`。

这样运行时就形成了一个非常自然的关系。

```text
                         AssetId<Mesh>
                               │
              ┌────────────────┼────────────────┐
              ▼                ▼                ▼
         Assets<Mesh>   AssetViews<GpuMesh>  AssetViews<CollisionShape>
              │                │                │
              ▼                ▼                ▼
           CPU Mesh         GPU Mesh        Physics Shape
```

所有派生表示共享来源资产的逻辑身份，每个类型拥有独立的存储。

ECS 也可以分别调度它们。

##### 4.3 如何定义派生行为？

这里我认为应该认真参考当前 ECS 和 Asset 的设计。

有两种方式。

###### C1：通过 Trait 定义派生逻辑

类似于：

```rust
pub trait AssetView: Send + Sync + Sized + 'static {
    type Source: Asset;
    type Param: SystemParam;
    type Error;

    fn prepare(
        source: &Self::Source,
        // ECS SystemParam 对应的运行时参数
    ) -> Result<Self, Self::Error>;
}
```

渲染模块实现：

```rust
impl AssetView for GpuTexture {
    type Source = Texture;

    // Device、Queue 等运行时依赖

    // 创建 GPU Texture 的具体逻辑
}
```

然后通过类似以下接口注册：

```rust
world.init_asset_view::<GpuTexture>();
```

自动安装相应的 System。

###### C2：Trait 描述数据关系，System 定义派生行为

Trait 只说明来源。

```rust
pub trait AssetView {
    type Source: Asset;
}
```

具体派生逻辑交给普通 ECS System。

```rust
fn prepare_gpu_textures(
    textures: Res<Assets<Texture>>,
    device: Res<RenderDevice>,
    queue: Res<RenderQueue>,
    mut gpu_textures: ResMut<AssetViews<GpuTexture>>,
) {
    // 准备需要更新的 GPU Texture
}
```

Mesh 可以独立声明自己的 System。

```rust
fn prepare_gpu_meshes(
    meshes: Res<Assets<Mesh>>,
    device: Res<RenderDevice>,
    mut gpu_meshes: ResMut<AssetViews<GpuMesh>>,
) {
    // 准备需要更新的 GPU Mesh
}
```

这样 ECS 可以自然表达准备行为所依赖的所有资源。

###### 两种方式的比较

| 对比项 | C1：Trait 驱动 | C2：System 驱动 |
|---|---|---|
| 简单派生逻辑 | 很方便 | 需要额外注册 System |
| 自动化程度 | 高 | 中 |
| ECS 参数表达 | 需要通过关联类型等方式接入 | 原生支持 |
| 多阶段准备 | 需要扩展 Trait 协议 | 自然支持 |
| 异步任务 | 需要统一抽象 | 可独立组织 |
| 批量处理 | 需要额外接口 | 自然支持 |
| 多个来源依赖 | 相对复杂 | 灵活 |
| 调度与性能分析 | 需要一定封装 | 直接利用 ECS |
| 特殊模块扩展 | 受 Trait 约束 | 灵活 |

我目前更倾向于 **C2 作为基础能力，同时为简单场景提供 C1 风格的便利接口**。

因为一旦把准备、异步、依赖、失败处理、发布等所有行为都塞进一个 Trait，很容易又创造出一套与 ECS System 并行的调度体系。

我们已经有 ECS 了，应该尽可能使用它。

---

#### 五、派生资产必须拥有的版本机制

这是我认为 C 最重要的部分。

特别是在我们已经开始考虑跨帧并行的情况下。

##### 5.1 资产身份与内容版本

目前 AssetSystem 已经存在：

```rust
AssetId<Texture>
```

但是它不足以表达资产内容版本。

我建议考虑新增一个通用概念，例如：

```rust
AssetRevision
```

组合在一起：

```rust
pub struct AssetVersion<A: Asset> {
    pub id: AssetId<A>,
    pub revision: AssetRevision,
}
```

这里的版本代表运行时已接受的资产内容版本。

例如：

```text
AssetId<Texture> = 100

第一次加载        Revision 1
修改采样器        Revision 2
修改纹理尺寸      Revision 3
重新导入源文件    Revision 4
```

AssetId 可以始终保持不变。

但每一个成功接受的内容版本都可以被独立识别。

同时，还需要区分异步加载请求的身份。

```text
ReloadRequestId    哪一次加载请求
AssetId            哪个运行时资产
AssetRevision      哪个已接受的内容版本
```

因为仅在加载完成时递增 Revision，仍然无法阻止旧任务晚到后覆盖新数据。

现有的 `AssetChanged` 使用 ECS Change Tick 跟踪变化，也不能直接替代这一套机制。它主要解决的是某个系统上次运行之后资产是否发生过变化。

##### 5.2 派生资产不必与来源资产同步完成

假设我们刚修改了地板纹理。

```text
Assets<Texture>
└── demo_floor
    └── Revision 5

AssetViews<GpuTexture>
└── demo_floor
    ├── Published Revision 4
    └── Preparing Revision 5
```

此时：

- CPU 资产已经是第 5 版。
- GPU 正在准备第 5 版。
- 游戏可以继续使用第 4 版。
- Inspector 可以知道第 5 版尚未完成运行时刷新。

当准备完成后：

```text
Assets<Texture>
└── Revision 5

AssetViews<GpuTexture>
├── Published Revision 4
└── Ready Revision 5
```

到达安全的发布边界：

```text
Assets<Texture>
└── Revision 5

AssetViews<GpuTexture>
├── Published Revision 5
└── Retired Revision 4
```

等待旧版本不再被任何在途帧使用后，才允许完成回收。

##### 5.3 不建议用一个简单的状态枚举描述全部情况

例如：

```rust
enum AssetViewState {
    Loading,
    Ready,
    Failed,
}
```

这个设计无法完整表达：

> 第 4 版正在正常使用，同时第 5 版准备失败。

我更倾向于把当前已发布版本与更新任务分别表达。

概念上类似：

```rust
struct AssetViewEntry<V> {
    published: Option<PublishedView<V>>,
    update: ViewUpdate<V>,
}
```

```rust
enum ViewUpdate<V> {
    Idle,
    Pending(...),
    Preparing(...),
    Ready(...),
    Failed(...),
}
```

这样能够自然表达：

| 当前版本 | 更新状态 | 实际行为 |
|---|---|---|
| 无 | Pending | 首次等待准备 |
| 无 | Failed | 首次准备失败 |
| V4 | Idle | 正常使用 V4 |
| V4 | Preparing V5 | 继续使用 V4 |
| V4 | Ready V5 | 等待发布 V5 |
| V4 | Failed V5 | 继续使用 V4，报告更新失败 |
| V5 | Idle | 正常使用 V5 |

这些类型仍然只是概念示意。实际实现时还需要通过私有字段和受控的状态转换，避免非法组合。

---

#### 六、跨帧并行后，版本机制会更加重要

假设地板纹理在 Frame 100 期间进行了修改。

| 时间 | Game Thread | Render Thread | GPU |
|---|---|---|---|
| T1 | Frame 100，提交 V5 | Frame 99，使用 V4 | Frame 98，使用 V4 |
| T2 | Frame 101 | Frame 100，准备 V5 | Frame 99，使用 V4 |
| T3 | Frame 102 | Frame 101，V5 准备完成 | Frame 100，使用 V4 |
| T4 | Frame 103 | Frame 102，发布 V5 | Frame 101，使用 V4 |
| T5 | Frame 104 | Frame 103，使用 V5 | Frame 102，使用 V5 |

这时候即使 V5 已经发布，V4 也不能立即被强制释放，因为 GPU 可能还在使用它。

而且我们还需要防止一种更隐蔽的问题。

```text
Frame 102

Scene Pass     使用 Texture V4
Game Pass      使用 Texture V5
Preview Pass   使用 Texture V5
```

如果各个 Pass 在执行时随时查询最新版本，就可能出现同一帧中的资源版本不一致。

因此我建议建立一个原则：

**每个渲染帧拥有一个明确的资产可见性边界。**

在进入该帧的绘制准备阶段时，确定本帧允许使用的资源版本集合。

之后即使后台产生了更新版本，也留到下一个安全边界发布。

这里不要求每帧复制全部 GPU 资产，可以通过版本固定、不可变引用、按需解析并保留引用等方式实现。

这也是跨帧并行架构中比单纯复制 Transform 更值得重视的部分。

---

#### 七、来源资产发生变化，如何影响其他派生资产？

这是 C 中另一个必须解决的问题。

假设地板材质的依赖关系如下：

```text
                  Material
                 /        \
             Texture      Shader
                │            │
                ▼            ▼
            GpuTexture    GpuShader
                 \         /
                  \       /
                  GpuMaterial
                       │
                       ▼
                 Prepared Draw
```

如果 Texture 变化了，Material 自身可能完全没有修改。

但是 `GpuMaterial` 可能需要更新。

而且不同变化的影响范围不同。

| 修改内容 | GPU Texture | Sampler | BindGroup | Pipeline |
|---|---|---|---|---|
| 仅修改像素 | 更新或替换 | 可复用 | 视资源是否替换而定 | 通常复用 |
| 修改采样设置 | 通常可复用 | 更新 | 更新 | 布局兼容时复用 |
| 修改尺寸 | 通常重建 | 可复用 | 更新 | 通常复用 |
| 修改采样类型 | 重建 | 视情况调整 | 重建 | 重新判断兼容性 |
| 修改 Shader | 无直接影响 | 无直接影响 | 视布局而定 | 重新编译相关变体 |

这里我认为应该区分三种依赖关系。

###### ① Asset Dependency

现有 AssetSystem 已经支持。

```text
Material → Texture
Material → Shader
```

描述资产加载和引用依赖。

###### ② Runtime View Dependency

方案 C 需要补充的概念。

```text
Texture → GpuTexture
Mesh → GpuMesh
GpuTexture → GpuMaterial
```

描述运行时表示依赖哪些输入，以及输入变化后哪些表示可能需要更新。

###### ③ GraphicsGraph Resource Dependency

我们刚刚确定的 FrameGraph 负责。

```text
Shadow Pass → ShadowMap → Lighting Pass
```

描述当前渲染任务之间的资源读写关系。

这三种依赖虽然都可以用图表示，但各自具有不同的含义、生命周期和处理规则。

**我不建议把它们全部合并成一个巨大的全局依赖图。**

尤其是哪些纹理变化需要导致 Pipeline 重建，这属于 Graphics 模块的专业知识。通用 AssetSystem 可以提供依赖记录和变更传播能力，具体的兼容性判断应当由渲染模块完成。

---

#### 八、C 的边界应该划在哪里？

这是决定 C 最终是否值得采用的关键。

我不希望为了支持 GPU 资产，把 `kairos_asset` 发展成一个覆盖所有运行时行为的超级框架。

初步建议的职责划分如下。

###### kairos_asset

负责通用能力。

```text
kairos_asset
├── Asset
├── AssetId
├── AssetRevision
├── Handle
├── Assets<T>
├── AssetEvent
├── AssetServer
│
└── Runtime Views
    ├── AssetView
    ├── AssetViews<T>
    ├── 来源与版本关系
    ├── 更新请求与结果校验
    ├── 已发布版本与候选版本
    └── 通用的变更通知
```

###### kairos_graphics

负责 GPU 和渲染领域能力。

```text
kairos_graphics
├── RenderDevice
├── RenderQueue
│
├── GpuTexture
├── GpuMesh
├── GpuShader
├── GpuMaterial
│
├── Prepare Systems
│   ├── prepare_textures
│   ├── prepare_meshes
│   ├── prepare_shaders
│   └── prepare_materials
│
├── Pipeline
│   ├── PipelineDescriptor
│   ├── PipelineKey
│   ├── PipelineCache
│   └── Pipeline Systems
│
├── GraphicsGraph
│   ├── Resource Declaration
│   ├── Pass Declaration
│   ├── Compiler
│   └── Execution Plan
│
└── GPU 生命周期
    ├── 帧边界发布
    ├── 在途资源引用
    └── 设备相关回收
```

###### kairos_ecs

继续提供通用运行基础设施。

```text
kairos_ecs
├── World
├── Component
├── Resource
├── System
├── Schedule
├── Message
└── Parallel Executor
```

这样：

- `kairos_asset` 不需要依赖 `kairos_graphics`。
- `kairos_asset` 不需要知道 wgpu。
- `kairos_graphics` 可以复用资产的通用能力。
- 所有运行时处理逻辑都可以使用 ECS System。
- GraphicsGraph 保持独立的 FrameGraph 定位。

---

#### 九、C 也有一个需要警惕的设计风险

**并非所有 GPU 对象都适合被定义为资产的派生表示。**

例如：

| GPU 对象 | 适合采用 AssetView 吗 |
|---|---|
| GpuTexture | ✅ 非常适合 |
| GpuMesh | ✅ 非常适合 |
| GpuShader | ✅ 适合 |
| GpuMaterial | ✅ 适合，但需要处理额外依赖 |
| Pipeline | ⚠️ 通常更适合描述符缓存 |
| Sampler | ⚠️ 通常更适合按配置共享 |
| BindGroupLayout | ⚠️ 通常更适合结构化缓存 |
| 临时 Render Target | ❌ 属于 FrameGraph 资源 |
| Instance Buffer | ❌ 属于帧数据 |
| CommandEncoder | ❌ 属于执行上下文 |
| Surface | ❌ 属于窗口与设备环境 |

如果强行要求所有 GPU 对象都走 AssetSystem，反而会引入大量无意义的资产身份、Handle 和生命周期操作。

因此，我倾向于让 C 解决**具有明确来源资产的运行时派生表示**，其他资源继续按照各自的领域规则设计。

---

#### 十、我建议我们先确定 C 的核心身份模型

深入到这里，我发现 C 还可以进一步划分成三种不同的设计哲学。

这是我认为接下来最值得先确定的部分。

###### C-A：派生结果也是完整的 Asset

```rust
Assets<Texture>
Assets<GpuTexture>
```

两者各自拥有 AssetId 和 Handle。

AssetSystem 新增通用派生关系，管理两者之间的关联。

```text
Handle<Texture>
       ↓
Handle<GpuTexture>
```

适合派生结果需要独立引用、独立管理生命周期的情况。

###### C-B：派生结果是来源资产的一种运行时表示

```rust
Assets<Texture>
AssetViews<GpuTexture>
```

通过相同的来源资产 ID 访问不同的运行时表示。

```text
AssetId<Texture>
    ├── Texture
    └── GpuTexture
```

GPU 表示不需要独立的资产身份，也不要求实现完整的 Asset Trait。

适合绝大多数一对一的运行时派生场景。

###### C-C：统一身份，允许同一种运行时表示存在多个特化实例

```text
AssetId<Texture>
    │
    ├── Texture
    │
    ├── GpuTexture<Device A>
    ├── GpuTexture<Device B>
    │
    ├── Thumbnail<128>
    └── Thumbnail<512>
```

概念上的访问方式：

```rust
views.get(texture_id, specialization_key)
```

一个来源资产可以根据设备、配置或其他运行时上下文产生多个派生实例，每个实例还可以拥有自己的内容版本。

| 能力 | C-A | C-B | C-C |
|---|---|---|---|
| 复用现有 Assets<T> | 最完整 | 部分 | 部分 |
| 共享来源资产身份 | 通过映射 | ✅ | ✅ |
| 独立的派生 Handle | ✅ | 默认没有 | 可选 |
| 一对多特化 | 支持 | 有限 | 原生支持 |
| 生命周期独立性 | 高 | 较低 | 可配置 |
| 实现复杂度 | 中 | 较低 | 较高 |
| 跨设备扩展 | 可以 | 需要按环境隔离 | 原生支持 |

**我目前推荐以 C-B 作为基础模型，并为 C-C 保留自然的扩展能力。**

还有一点需要明确，上一轮讨论的备选方案 B 与这里的 C-B 有一个重要区别。前者仅由 Graphics 模块实现 `RenderAssets<T>`，后者则由 AssetSystem 提供通用的 `AssetViews<T>`。

我想先听听你对这个最基础问题的判断：

**在你的理解里，一张 GpuTexture 应该是一份拥有独立身份和生命周期的 Asset，还是同一个 Texture Asset 在 GPU 环境中的一种运行时表示？**

这个选择会直接决定我们是否需要第二套资产 ID、是否需要独立 Handle、如何设计存储，以及未来跨帧并行中的资源所有权。

<a id="turn-13"></a>

### 第 13 轮　线程模式、资产版本和 CPU 像素释放

> 本篇收录第 2～8 节。同轮的第 1 节见[渲染管线重构](./render-pipeline-refactor-conversation.md#turn-13)。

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

#### 二、当前 AssetId 和 Handle 到底有没有 Version？

你确实没有记错。

我专门翻了一下 Git 历史，发现旧版本 AssetSystem 中确实同时存在 `version` 和 `modify_count`，甚至旧版渲染管线就是通过它们来判断缓存是否有效的。

而且项目中还专门有一份 ADR 记录了这次变化。

[ADR 0005：Asset 模块重构策略，第 48 行](../adr/0005-kairos-asset-rewrite-strategy-and-deviations.md#L48)

> **`modify_count` 退场**：渲染缓存曾靠每帧比对 `version`/`modify_count` 数字失效。新核心改事件驱动。

这里存在两代设计。

##### 2.1 旧版 AssetSystem

我从 `9714de70` 之前的代码中找到了原来的实现。

旧版 AssetIndex：

```rust
struct AssetIndex {
    index: usize,
    version: u32,
}
```

旧版资产存储中还存在：

```rust
Entry::Some {
    value,
    version: u32,
    modify_count: u64,
}
```

旧版渲染缓存会同时检查：

```rust
cache.version == version
    && cache.modify_count == current_modify_count
```

它实际上区分了两种变化。

| 字段 | 作用 |
|---|---|
| version | 槽位被回收、重新分配之后的代次 |
| modify_count | 当前资产被修改的计数 |

这套实现后来随着 AssetSystem 重构被替换了。

##### 2.2 当前 AssetSystem

现在的 [AssetIndex](../../kairos_asset/src/index.rs#L20) 仍然保留了类似 Version 的东西。

```rust
pub struct AssetIndex {
    index: u32,
    generation: u32,
}
```

`generation` 的作用与旧版 `version` 基本一致。

它解决的是**过期引用问题**。

例如：

```text
第一次加载地板纹理

Index = 42
Generation = 1
```

地板纹理被彻底卸载后，槽位被回收。

随后另一张天空纹理复用了相同的槽位。

```text
Index = 42
Generation = 2
```

此时旧引用：

```text
AssetId(42, 1)
```

无法错误地访问：

```text
AssetId(42, 2)
```

具体可以查看 [AssetIndexAllocator::reserve](../../kairos_asset/src/index.rs#L90)。

###### 那么修改同一张纹理时呢？

当前的 [DenseAssetStorage::insert](../../kairos_asset/src/assets.rs#L99) 核心逻辑是：

```rust
if *generation == index.generation() {
    let exists = value.is_some();

    *value = Some(asset);

    Ok(exists)
}
```

注意这里不会递增 generation。

而是在 [insert_with_index](../../kairos_asset/src/assets.rs#L339) 中，根据原有资产是否存在发送事件。

```rust
if replaced {
    // AssetEvent::Modified
} else {
    // AssetEvent::Added
}
```

整个重载流程如下：

```text
AssetServer.reload()
    ↓
找到当前存活的 Handle
    ↓
使用原有 AssetId 发起异步加载
    ↓
加载完成
    ↓
PreUpdate 处理 InternalAssetEvent
    ↓
检查 AssetId 是否仍然有效
    ↓
覆盖原有槽位的资产值
    ↓
发送 AssetEvent::Modified
    ↓
渲染模块接收事件并清理缓存
```

现有的 [reload_picks_up_new_bytes 测试](../../kairos_asset/src/tests/server.rs#L852) 也验证了相同的 Handle 可以读取重载后的新内容。

##### 2.3 目前项目中存在的版本相关机制

| 机制 | 是否存在 | 用途 |
|---|---|---|
| AssetIndex.generation | ✅ | 防止槽位复用造成过期引用 |
| Handle 引用计数 | ✅ | 跟踪资产生命周期 |
| AssetEvent::Modified | ✅ | 通知资产发生变化 |
| AssetChanges 中的 ECS Tick | ✅ | 检测某个 System 上次运行之后发生的变化 |
| ProcessedInfo.hash / full_hash | ✅ | 资产加工结果及其依赖的有效性判断 |
| Asset 内容 Revision | ❌ | 区分同一运行时资产的不同内容版本 |
| Reload 请求序号 | 当前重载回执中没有 | 区分同一资产的多次异步加载请求 |
| GPU 已发布版本 | ❌ | 确定渲染侧正在使用哪一次内容更新 |

所以我修正一下之前的表述。

**当前 AssetSystem 有版本机制，但现有 generation 无法承担跨帧资源更新所需的内容版本语义。**

而且我也不建议直接恢复旧版 `modify_count` 每帧轮询的做法。

应该保留目前的事件驱动机制，在此基础上补充必要的版本信息。

例如未来可以考虑：

```rust
AssetEvent::Modified {
    id: AssetId<A>,
    revision: AssetRevision,
}
```

让事件负责通知变化，Revision 负责识别变化对应的内容版本。

---

#### 三、GPU 纹理上传之后，如何释放 CPU 纹理数据？

这是今天最值得深入讨论的问题。

我认为它涉及三个必须独立表达的生命周期。

##### 3.1 资产身份、CPU 数据、GPU 数据

以一张地板纹理为例。

```text
                Texture Asset
                      │
        ┌─────────────┼─────────────┐
        ▼             ▼             ▼
    资产身份       CPU 数据        GPU 数据
    Identity      CPU Payload     GPU View

    AssetId       PixelDatas      Texture
    Handle        Mipmaps         TextureView
    来源信息                       ...
```

这里的三部分可以分别拥有不同的生命周期。

| 阶段 | 资产身份 | CPU 像素数据 | GPU 纹理 |
|---|---|---|---|
| 发起加载 | ✅ | ❌ | ❌ |
| 加载完成 | ✅ | ✅ | ❌ |
| GPU 上传中 | ✅ | ✅ | 准备中 |
| GPU 上传完成 | ✅ | ✅ | ✅ |
| 释放 CPU 像素 | ✅ | ❌ | ✅ |
| 需要重新编辑 | ✅ | 重新获取 | ✅ |
| 最后一个使用者释放 | 进入回收 | 可释放 | 等待安全回收 |
| 最终回收 | ❌ | ❌ | ❌ |

其中最重要的设计原则是：

**释放 CPU 侧的像素数据，不应该等同于卸载 Texture Asset。**

目前的资产实现还没有明确表达这两种操作的区别。

##### 3.2 为什么现在不能直接调用 Assets::remove？

当前 [Texture](../../kairos_graphics/src/texture.rs#L96) 的结构是：

```rust
pub struct Texture {
    pub width: u32,
    pub height: u32,
    pub format: TextureFormat,
    pub data: Vec<PixelDatas>,
    pub sampler: SamplerConfig,
}
```

假设纹理已经上传到 GPU，然后我们执行：

```rust
textures.remove(texture_id);
```

会发生以下事情：

```text
Assets<Texture>::remove()
    ↓
移除整个 Texture 值
    ↓
发送 AssetEvent::Removed
    ↓
RenderPipeline::invalidate_caches()
    ↓
清理 GPU TextureCache
```

而且当前绘制代码在访问 TextureCache 之前，还会先查询 CPU Texture。

[render_pipeline.rs:790](../../kairos_graphics/src/render_pipeline.rs#L790)

```rust
let Some(texture_asset) = textures.get(texture_handle) else {
    // 跳过本次绘制
    continue;
};
```

因此，即使强行让 GPU 缓存继续存在，当前绘制路径也无法正常使用它。

另外，对于槽位型资产，现有 `remove()` 虽然不会立即回收 AssetIndex，但它会移除整个资产值并发送 Removed，这与我们希望表达的释放像素数据仍然有显著区别。

更不能简单地调用：

```rust
texture.data.clear();
```

因为：

- `clear()` 不保证释放外层 Vec 的容量。
- 空数据不能明确区分未加载、主动释放和异常状态。
- 当前一些旧编辑器预览代码会直接访问 `texture.data[0]`。
- 受跟踪的修改还可能触发 Modified，导致 GPU 缓存再次失效。
- CPU 数据重新获取缺少明确协议。

我们需要在数据模型上解决这个问题。

---

#### 四、我建议引入 Residency（驻留）概念

这里我认为有必要引入一个引擎领域中常见的概念：

**Residency，资源驻留。**

它描述的是一份数据当前存在于哪个存储环境中，以及是否需要继续保留。

例如：

```text
Texture Asset
│
├── 项目源文件             Disk
├── 解码后的纹理数据        CPU Memory
├── GPU 纹理              GPU Memory
└── 缩略图                Editor Memory
```

这些表示可以独立存在。

同一个资产不需要始终同时保留所有表示。

我认为有三种具体设计方案。

##### 4.1 方案一：Texture 内部将像素数据设计为可释放

这是最简单的方式。

```rust
pub struct Texture {
    pub width: u32,
    pub height: u32,
    pub format: TextureFormat,
    pub sampler: SamplerConfig,

    pixels: CpuTextureData,
}
```

```rust
enum CpuTextureData {
    Resident(Vec<PixelDatas>),
    Evicted,
}
```

GPU 上传完成，且确认没有其他 CPU 使用者需要像素数据后：

```rust
texture.release_cpu_data();
```

此时 World 中仍然存在：

```text
Assets<Texture>
└── Texture
    ├── width
    ├── height
    ├── format
    ├── sampler
    └── pixels = Evicted

AssetViews<GpuTexture>
└── GpuTexture
    ├── texture
    └── view
```

###### 优点

- 改动较小。
- 继续使用现有 Handle。
- 纹理描述信息完整保留。
- GPU 纹理可以独立存活。
- 可以根据纹理用途决定是否释放 CPU 数据。

###### 缺点

- 每一种资产类型都需要自行处理驻留逻辑。
- 修改驻留状态需要与内容修改事件区分。
- Mesh 等其他类型会重复类似设计。
- CPU 数据的重新请求和使用者协调容易散落到各个模块。

这个方案适合局部解决 Texture 的需求。

---

##### 4.2 方案二：Assets<T> 统一支持 CPU 数据驱逐

将整个 CPU 资产值设计为可驱逐，同时保留其身份和资产记录。

概念上类似：

```text
Assets<Texture>
└── AssetEntry
    ├── AssetId
    ├── Revision
    ├── Source
    ├── LoadState
    └── Value
         ├── Resident(Texture)
         └── Evicted
```

此时：

```rust
textures.get(texture_id)
```

可能取不到 Texture。

但是：

```rust
handle.id()
```

仍然有效，而且：

```rust
gpu_textures.get(texture_id)
```

仍然能够获得 GPU 纹理。

###### 优点

- CPU 驻留管理成为通用能力。
- 所有资产类型都能使用。
- 能够彻底释放 CPU 资产值。
- 资产身份和 CPU 内容明确分离。

###### 缺点

- 对现有 AssetSystem 的影响比较大。
- `Assets::get()` 返回 None 的含义变得更加复杂。
- 可能同时丢失仍然需要的描述信息。
- 重载、依赖、引用计数和 LoadState 都需要重新定义部分语义。
- 对持有其他资产强 Handle 的复合资产，驱逐时可能意外释放其依赖。

例如，一个 Material 持有 Texture 和 Shader 的 Handle。

如果直接驱逐整个 Material 值，就会 Drop 这些 Handle，需要额外考虑是否应该继续维持依赖关系。

所以这个方案很通用，但复杂度也比较高。

---

##### 4.3 方案三：CPU 大块数据本身也是一种运行时表示

这是我在重新考虑 C-B 之后，最感兴趣的方向。

既然 GPU Texture 是 Texture Asset 的一种运行时表示，那么为什么 CPU PixelData 一定要永久内嵌在 Texture Asset 里面？

我们可以将纹理的逻辑描述与大块数据分离。

```text
                   Texture Asset
                  AssetId<Texture>
                         │
          ┌──────────────┼──────────────┐
          ▼              ▼              ▼
       Texture       TexturePixels    GpuTexture
       逻辑描述        CPU 表示          GPU 表示
```

具体可能是：

```rust
pub struct Texture {
    pub width: u32,
    pub height: u32,
    pub format: TextureFormat,
    pub mip_count: u32,
    pub sampler: SamplerConfig,
}
```

```rust
pub struct TexturePixels {
    pub mipmaps: Vec<PixelDatas>,
}
```

```rust
pub struct GpuTexture {
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
}
```

存储关系：

```rust
Assets<Texture>
AssetViews<TexturePixels>
AssetViews<GpuTexture>
```

其中 TexturePixels 和 GpuTexture 都使用 `AssetId<Texture>` 作为来源身份。

```text
AssetId<Texture> = 42
│
├── Assets<Texture>
│   └── Texture Descriptor
│
├── AssetViews<TexturePixels>
│   └── CPU Mip Data
│
└── AssetViews<GpuTexture>
    └── GPU Texture
```

纹理上传完成之后，可以直接释放 `TexturePixels` 表示。

```text
AssetId<Texture> = 42
│
├── Assets<Texture>
│   └── Texture Descriptor
│
├── AssetViews<TexturePixels>
│   └── 不驻留
│
└── AssetViews<GpuTexture>
    └── GPU Texture
```

不会影响 Texture 的身份，也不会影响 GpuTexture 的有效性。

###### 这套设计还可以扩展到 Mesh

```text
AssetId<Mesh>
│
├── Assets<Mesh>
│   ├── Bounds
│   ├── SubMeshes
│   └── VertexLayout
│
├── AssetViews<MeshGeometry>
│   ├── Vertices
│   └── Indices
│
├── AssetViews<GpuMesh>
│   ├── VertexBuffer
│   └── IndexBuffer
│
└── AssetViews<CollisionShape>
    └── Physics Data
```

假设 GPU Mesh 和 CollisionShape 都已经准备完成。

如果没有其他系统需要访问原始顶点数据，就可以释放 MeshGeometry。

GPU 和物理系统继续工作。

###### 方案三也引入了新的问题

它意味着 AssetView 可能依赖另一个 AssetView。

```text
Texture Source
      ↓
TexturePixels
      ↓
GpuTexture
```

并且 TexturePixels 可能由 AssetLoader 在首次加载时直接产生。

因此需要考虑：

- AssetLoader 如何返回逻辑资产和初始 CPU 表示。
- 如何让一个 View 声明对其他 View 的准备依赖。
- 如何按需重新获取已驱逐的 CPU 数据。
- 如何确保重新获取的数据对应正确版本。
- 如何处理没有磁盘来源的运行时资产。

这会扩大方案 C 的设计范围，但我认为它有比较大的长期价值。

---

#### 五、GpuTexture 的生命周期到底由谁控制？

无论以上采用哪种方案，我都建议明确区分三种引用。

##### 5.1 逻辑资产引用

```rust
Handle<Texture>
```

表达：

> 我仍然需要这张纹理资产。

例如 Material 持有：

```rust
pub struct Material {
    pub texture: Option<Handle<Texture>>,
}
```

它应该维持纹理资产的逻辑生命周期，但不应该强制所有 CPU 像素永久驻留。

##### 5.2 特定表示的使用需求

例如暂定一个概念：

```rust
ViewLease<TexturePixels>
```

表达：

> 我正在使用这份 CPU 像素数据，在使用结束之前请不要驱逐它。

可能的使用者包括：

- GPU 上传任务。
- Texture Inspector。
- CPU 侧图像处理。
- 缩略图生成。
- 脚本读取或修改像素。

当这些使用者全部释放需求之后，驻留策略允许 AssetSystem 回收 CPU 大块数据。

具体实现未必需要独立的 Lease 类型。同步 ECS 查询可以直接使用借用约束，跨线程任务则可以通过不可变共享数据等方式维持寿命。

##### 5.3 在途帧的 GPU 资源引用

渲染线程准备 Frame N 时，需要获得该帧对应的 GPU 资源版本。

```text
GpuTexture V4
   │
   ├── Published View
   ├── Frame 100
   └── Frame 101
```

此时 Texture 更新到了 V5。

```text
GpuTexture V4
   ├── Frame 100
   └── Frame 101

GpuTexture V5
   ├── Published View
   └── Frame 102
```

V4 虽然已经不再是最新版本，但仍然可能被旧帧引用。

因此在途帧可以持有具体 GPU 对象的共享引用或其他所有权凭证，GPU 侧实际回收遵守后端的资源使用规则。需要手动复用的内存和缓冲区，还必须遵守提交完成的同步约束。

###### 最终的关系

```text
Material
    │
    │ Handle<Texture>
    ▼
Texture 逻辑资产
    │
    ├── CPU 像素表示
    │       │
    │       └── CPU 使用需求决定驻留
    │
    └── GPU 纹理表示
            │
            ├── 当前发布版本
            ├── GPU 使用需求
            └── 在途帧引用
```

我们还要特别避免一种情况：

```text
Handle<Texture>
      ↓
GpuTexture
      ↓
Handle<Texture>
```

也就是派生存储永久持有来源资产的强 Handle，同时又等待来源资产被释放才清理派生存储。

这会造成生命周期上的循环依赖。

派生存储原则上可以使用来源 AssetId 关联资产，强引用只在确实需要维持来源或具体版本存活的期间持有。

---

#### 六、哪些纹理应该释放 CPU 数据？

我认为应该提供明确的驻留策略。

例如：

```rust
enum CpuResidency {
    Keep,
    DiscardAfterPrepare,
    OnDemand,
}
```

| 策略 | 行为 | 适用场景 |
|---|---|---|
| Keep | 持续保留 CPU 数据 | CPU 读写、动态修改、无法重建的纹理 |
| DiscardAfterPrepare | 完成所需派生准备后释放 | 普通游戏材质纹理 |
| OnDemand | 有使用需求时加载，允许空闲驱逐 | 编辑器预览、偶尔读取的数据 |

这里还需要考虑重新构建能力。

例如：

| 来源 | 释放后如何恢复 |
|---|---|
| PNG 源文件 | 重新读取并解码 |
| 已加工的 Texture 产品 | 重新读取对应产物 |
| 程序生成纹理 | 重新运行生成逻辑 |
| 网络下载纹理 | 重新读取缓存或下载 |
| GPU 动态绘制结果 | 重新绘制或按需回读 |
| 不可重建的运行时纹理 | 保留必要数据，或由调用方明确承担丢失风险 |

尤其是 GPU Device Lost 时，如果 CPU 数据已经释放，就需要具备重新构建 GPU 资源的能力。

另外，运行时热更新期间，如果我们还要保证失败后能恢复旧版本，就需要考虑旧版本的来源数据是否仍然可获得。磁盘文件可能已经被新版本覆盖，仅仅保存文件路径并不一定足够。

---

#### 七、目前我的整体倾向

经过这一轮讨论，我会将方案调整为以下方向。

| 议题 | 当前倾向 |
|---|---|
| 游戏与渲染执行 | 跨帧并行 |
| 独立渲染执行环境 | 方案三 |
| 单线程正式运行模式 | 不保留 |
| GraphicsGraph | 已确定采用完整 FrameGraph |
| GPU 资产身份 | C-B，共享来源资产身份 |
| AssetSystem | 扩展通用运行时表示机制 |
| 版本管理 | 保留 generation，补充内容 Revision 与请求身份 |
| 生命周期 | 分离逻辑资产、CPU 驻留、GPU 驻留和在途帧引用 |
| CPU 大块数据 | 倾向设计为可独立释放的运行时表示 |
| Manager | 避免集中式超级管理对象，采用 ECS Resource、System 组织 |

---

##### 八、我认为现在最值得确定的一个问题

我们接下来需要决定，**未来 KairosEngine 中的 Asset 在概念上究竟代表什么？**

###### A．Asset 代表完整的 CPU 资产数据

```text
Asset = 描述信息 + CPU 数据

Assets<Texture>
AssetViews<GpuTexture>
```

CPU 数据的可释放性由各个资产类型自己实现。

###### B．Asset 代表逻辑资产，CPU 与 GPU 数据都是它的运行时表示

```text
Asset = 逻辑身份 + 必要描述信息

Assets<Texture>
AssetViews<TexturePixels>
AssetViews<GpuTexture>
```

不同运行时表示可以独立准备、驻留、更新和释放。

###### C．混合模式

AssetSystem 支持 B 的能力，但不强制每个资产类型拆分其 CPU 数据。

```text
Texture
├── TexturePixels
└── GpuTexture

Mesh
├── MeshGeometry
├── GpuMesh
└── CollisionShape

Material
└── GpuMaterial

普通配置资产
└── 直接保存在 Assets<T> 中
```

**我目前最推荐 C。**

对于 Texture、Mesh 等大块数据资产，提供 CPU 与 GPU 独立驻留的能力。对于 Material、配置、脚本描述等本身很轻量的资产，继续直接保留完整的 CPU 数据，避免所有资产都被迫引入额外的间接访问和管理成本。

这也意味着我们本轮讨论可能会形成一个独立于渲染重构的基础设施设计议题——**AssetSystem 的运行时表示与驻留机制**。我认为它值得先设计清楚，再决定后续渲染模块如何接入。

<a id="turn-14"></a>

### 第 14 轮　构造依赖与驻留决策

**用户**

C, 你说的 AssetView可能依赖另一个AssetView的问题我觉得不太对，这样改造之后，TexturePixels 和 GpuTexture 是不是都可以依赖于 TextureHandle? 哦，我想到了，它们或许在构造顺序上有时序依赖关系
另外这样做的话，你说的这个驻留概念关键在于谁来判断资源什么时候处于驻留或可释放状态，以及什么时候释放

**助手**

确定，采用 **C 混合模式**。AssetSystem 提供运行时表示与独立驻留的能力，各资产类型根据自己的需求决定是否使用。

你刚才想到的构造时序依赖非常关键。我认为我们需要进一步区分**身份依赖、构造依赖和生命周期依赖**，否则很容易把 AssetView 设计成一个过于复杂的依赖管理系统。

#### 一、TexturePixels 和 GpuTexture 的依赖关系

你说得对，它们完全可以共享同一个 `Handle<Texture>` 所指向的资产身份。

```text
                  Handle<Texture>
                         │
                         ▼
                    AssetId<Texture>
                         │
          ┌──────────────┼──────────────┐
          ▼              ▼              ▼
       Texture      TexturePixels    GpuTexture
       逻辑描述        CPU 表示         GPU 表示
```

但是这里存在三种不同的关系。

##### 1.1 身份依赖（Identity）

TexturePixels 和 GpuTexture 都属于同一个 Texture。

```rust
let id = texture_handle.id();

textures.get(id);
texture_pixels.get(id);
gpu_textures.get(id);
```

它们都可以通过同一个 AssetId 寻址。

这里没有必要为 GpuTexture 和 TexturePixels 分别分配独立的资产 ID。

##### 1.2 构造依赖（Preparation Dependency）

创建 GpuTexture 时通常需要 TexturePixels。

```text
Texture ────────────┐
                    ├── prepare_gpu_texture ──→ GpuTexture
TexturePixels ──────┤
                    │
RenderDevice ───────┤
RenderQueue ────────┘
```

这个依赖只在构造或更新期间存在。

GPU 上传任务完成对 CPU 像素的读取之后，就可以解除对 TexturePixels 的使用需求。

而且未来还有可能出现其他构造方式。

```text
TexturePixels ──────────────→ GpuTexture

GPU Compute ────────────────→ GpuTexture

Render Target ──────────────→ GpuTexture

已有 GPU Texture Copy ──────→ GpuTexture
```

所以我认为甚至不应该在 `GpuTexture` 类型本身强制声明它永远依赖 `TexturePixels`。

这个依赖更适合通过具体的 Prepare System 表达。

##### 1.3 生命周期依赖（Lifetime Dependency）

GpuTexture 创建完成之后，即使 TexturePixels 被释放，它依然可以正常存在。

```text
Texture
  │
  ├── TexturePixels     已释放
  │
  └── GpuTexture        正常使用
```

但是有些关系确实存在长期的生命周期依赖。

例如某个已经构建完成的 GPU BindGroup 需要其引用的 GPU 资源保持有效。

这应该通过实际的资源引用和后端所有权规则保证。

###### 总结

| 关系 | TexturePixels 与 GpuTexture |
|---|---|
| 身份关系 | 共享同一个 Texture AssetId |
| 构造依赖 | 某些构造路径存在 |
| 更新依赖 | 根据发生变化的内容决定 |
| 生命周期依赖 | 通常可以独立 |
| 执行顺序依赖 | 由准备任务及其就绪条件决定 |

这让我对之前的设计产生了一个调整。

**AssetSystem 初期不一定需要实现一整套通用的 AssetView 依赖图。**

很多构造依赖可以通过现有的 ECS System、Schedule、数据访问和异步任务完成条件来表达。

例如：

```rust
prepare_texture_pixels
    ↓
prepare_gpu_textures
    ↓
prepare_gpu_materials
```

对于同步工作，可以直接表达 System 顺序。对于异步工作，则需要进一步检查任务结果是否已经就绪，仅靠 `.after()` 无法保证异步任务完成。

这样可以避免 AssetSystem 再实现一套与 ECS 和 GraphicsGraph 重叠的调度系统。

---

#### 二、驻留机制的核心：谁决定资源什么时候释放？

这是我认为现在最重要的问题。

我们先以一张纹理为例。

假设已经有三个系统在使用它：

```text
TexturePixels
    │
    ├── GPU 上传系统
    ├── Texture Inspector
    └── 缩略图生成系统
```

GPU 上传完成后，能不能立即释放 CPU 数据？

显然不能，因为 Inspector 和缩略图生成系统可能还在使用。

那么谁有资格决定释放？

- GPU 上传系统不知道 Inspector 是否正在使用。
- Inspector 不知道缩略图是否正在生成。
- TexturePixels 自己也不知道外部还有多少使用需求。
- AssetSystem 可以跟踪使用关系，但不了解所有领域的具体业务逻辑。

因此我建议将驻留管理拆分为三个职责。

| 职责 | 负责人 |
|---|---|
| 谁需要资源 | 资源消费者 |
| 资源是否允许释放 | AssetSystem 根据使用状态和策略判断 |
| 何时执行释放 | 对应的 ECS 生命周期系统 |

这里还需要 GPU 模块提供设备相关的安全回收条件。

整个设计可以遵循一个原则：

**消费者声明需求，AssetSystem 维护状态，策略决定是否保留，ECS System 执行回收。**

避免由某一个中心化的 Manager 了解所有消费者的业务逻辑。

---

#### 三、我认为有三种驻留管理方案

##### 方案一：显式手动管理

由使用资源的业务代码主动控制。

```rust
asset_views.load(id);
asset_views.unload(id);
```

例如：

```rust
fn upload_texture(...) {
    let pixels = ...;

    upload_to_gpu(pixels);

    texture_pixels.unload(id);
}
```

这是最容易实现的方式。

但存在几个明显的问题：

- 多个使用者之间需要协调。
- 容易提前释放资源。
- 容易忘记释放资源。
- 异步任务取消时需要额外清理。
- 消费者必须了解其他模块的资源使用情况。

这种方式我不推荐作为默认机制。

---

##### 方案二：完全基于引用计数

参考我们现有的 `Handle<T>`。

给特定 AssetView 提供一种独立的使用凭证。

这里暂且叫 `AssetViewHandle<V>`。

```rust
let pixels = texture_pixels.acquire(texture_id);
```

只要这个凭证还存在，CPU 像素数据就不能被驱逐。

```text
TexturePixels
    │
    ├── GPU 上传任务       +1
    ├── Inspector         +1
    └── 缩略图生成任务      +1

引用计数 = 3
```

GPU 上传完成：

```text
引用计数 = 2
```

Inspector 关闭：

```text
引用计数 = 1
```

缩略图生成完成：

```text
引用计数 = 0
```

此时 Resource 可以被释放。

这种设计与目前 AssetSystem 的强 Handle 生命周期非常接近。

当前已有：

- [StrongHandle::drop](../../kairos_asset/src/handle.rs#L103)
- [Assets::track_assets](../../kairos_asset/src/assets.rs#L483)

最后一个强 Handle 被释放时，发送 DropEvent，由 ECS System 在合适的阶段处理回收。

这个机制值得复用。

###### 但是完全基于引用计数也有问题

假设某张纹理每隔几帧才会使用一次。

```text
Frame 1    使用 → 加载
Frame 2    无引用 → 释放
Frame 3    使用 → 加载
Frame 4    无引用 → 释放
```

这样会导致大量重复加载和资源抖动。

另外，一些纹理虽然暂时没有消费者，但可能具有很高的重新加载成本。

所以我认为：

**引用计数归零应该代表资源具备了被释放的条件，不一定意味着必须立即释放。**

---

##### 方案三：使用需求 + 驻留策略 + 生命周期系统

这是我目前最推荐的方式。

它在方案二的基础上增加驻留策略。

```text
                资源消费者
                    │
                    │ Acquire / Drop
                    ▼
              AssetView 使用状态
                    │
                    ▼
               是否仍被使用？
                /         \
              是           否
              │            │
           保持驻留         ▼
                       驻留策略
                          │
             ┌────────────┼────────────┐
             ▼            ▼            ▼
          立即释放      延迟释放      继续缓存
             │            │            │
             └────────────┼────────────┘
                          ▼
                  生命周期回收系统
```

它解决两个不同的问题。

- 使用需求决定资源**能不能释放**。
- 驻留策略决定资源**应不应该现在释放**。

我认为这是整个驻留机制中最重要的一处分离。

---

#### 四、应该如何表达驻留策略？

我初步考虑可以提供四种策略。

```rust
pub enum ResidencyPolicy {
    Retain,
    ReleaseWhenUnused,
    ReleaseAfter(Duration),
    Budgeted,
}
```

这里只是讨论语义，暂时不确定最终 API。

| 策略 | 含义 | 典型用途 |
|---|---|---|
| Retain | 逻辑资产存活期间尽量保持驻留 | 高频使用、不可重建数据 |
| ReleaseWhenUnused | 无使用需求且满足安全条件后释放 | GPU 上传使用的 CPU 像素 |
| ReleaseAfter | 空闲一段时间后释放 | Inspector、编辑器预览 |
| Budgeted | 在内存预算内尽量缓存，压力下驱逐 | 大型场景纹理、Mesh、缩略图 |

不同 AssetView 可以使用不同的驻留策略。

例如：

```text
Texture Asset
│
├── TexturePixels
│   └── ReleaseWhenUnused
│
├── GpuTexture
│   └── Retain
│
└── TextureThumbnail
    └── Budgeted
```

同一份 Texture 的三种表示拥有不同的生命周期策略。

##### 4.1 游戏运行时

```text
Assets<Texture>
    └── 保留描述信息

AssetViews<TexturePixels>
    └── 上传后，无使用需求则释放

AssetViews<GpuTexture>
    └── 随逻辑资产保留
```

##### 4.2 编辑器运行时

```text
Assets<Texture>
    └── 保留描述信息

AssetViews<TexturePixels>
    └── Inspector 使用期间保留
        Inspector 关闭后允许延迟释放

AssetViews<GpuTexture>
    └── 由渲染需求和驻留策略决定

AssetViews<TextureThumbnail>
    └── 按缩略图缓存预算管理
```

##### 4.3 不可重建的运行时纹理

例如由用户在游戏运行期间绘制产生的纹理，而且没有保存到文件中。

```text
TexturePixels
    └── Retain
```

对于这种资产，不能仅仅因为引用计数为零就自动丢弃唯一有效的数据。

需要先确认它是否具备重新构建能力，或者调用方是否明确允许丢弃。

---

#### 五、驻留需求应该如何表达？

这里我想再进一步讨论，因为这直接关系到未来 API 的使用体验和性能。

我认为需要区分三种不同的访问方式。

##### 5.1 临时访问

某个 ECS System 在执行期间只读一次现有数据。

```rust
fn inspect_texture(
    pixels: Res<AssetViews<TexturePixels>>,
) {
    if let Some(data) = pixels.get(id) {
        // 读取像素数据
    }
}
```

这种访问利用 Rust 的借用机制和 ECS 的读写冲突检测即可。

在 System 持有只读借用期间，回收系统不能同时获得同一存储的可变访问。

**没有必要为每次 get() 都增加原子引用计数。**

这一点对于渲染性能很重要。

假设一个场景有十万个绘制实例，没有必要让每次绘制都产生额外的原子增减操作。

##### 5.2 跨帧持续需求

例如 Texture Inspector 打开时，需要保证纹理像素在整个编辑期间保持可用。

可以提供如下概念接口：

```rust
let demand = texture_pixels.request(texture_handle);
```

Inspector 持有这个需求凭证。

```rust
struct TextureInspector {
    pixels: AssetViewRequest<TexturePixels>,
}
```

当 Inspector 被关闭时：

```rust
drop(demand);
```

其使用需求自动解除。

特别注意，Request 创建时数据不一定已经就绪。

它表达的是接下来需要这份数据。

```text
Request 创建
    ↓
检查当前驻留状态
    ↓
已经驻留？ ── 是 ──→ 可直接访问
    │
    否
    ↓
触发准备或重新加载
    ↓
准备完成
    ↓
可访问
```

这里可以沿用现有 AssetSystem 的异步加载体验。

##### 5.3 跨线程、跨帧的具体版本引用

例如后台 GPU 上传任务取得：

```text
TexturePixels Revision 5
```

在任务运行期间，用户再次修改了纹理，产生 Revision 6。

这时候即使 Assets 中已经发布了 Revision 6，正在运行的上传任务仍然必须安全地访问 Revision 5 的数据。

这种情况下，仅有逻辑需求凭证还不够。

我们需要维护具体数据版本的所有权。

例如内部可以使用：

```rust
Arc<TexturePixels>
```

或其他具备同等生命周期保证的所有权机制。

```text
TexturePixels V5
    └── GPU 上传任务持有

TexturePixels V6
    ├── 当前发布版本
    └── Inspector 使用
```

当 V5 上传任务完成时，检查它是否仍然对应需要发布的版本。

如果已经过期，丢弃结果并释放相关引用。

###### 这三种访问的区别

| 访问方式 | 表达的需求 | 是否需要长期引用计数 |
|---|---|---|
| `get()` | 当前 System 临时读取 | 不需要 |
| `request()` | 希望该表示持续可用 | 需要跟踪使用需求 |
| 具体版本引用 | 保证正在使用的数据版本有效 | 需要所有权保证 |

我认为这三者不应该混在同一种 Handle 语义中。

---

#### 六、释放到底发生在什么时候？

我建议参考当前 AssetSystem 的 ECS 生命周期处理方式。

避免让任意消费者在 Drop 的瞬间直接操作整个资产存储。

未来可能具有以下几类 System。

```text
AssetView Systems
│
├── track_view_requests
│   └── 处理需求新增和释放
│
├── prepare_asset_views
│   └── 准备缺失或过期的表示
│
├── publish_asset_views
│   └── 发布准备完成的表示
│
├── evaluate_residency
│   └── 根据使用需求和策略选择驱逐对象
│
└── retire_asset_views
    └── 执行安全回收
```

每种 AssetView 按需注册对应的 System。

概念上例如：

```rust
track_view_requests::<TexturePixels>
track_view_requests::<GpuTexture>

evaluate_residency::<TexturePixels>
evaluate_residency::<GpuTexture>
```

这些仍然是普通 ECS System，各自操作类型化资源。

不存在一个统一的 `AssetViewManager` 遍历整个引擎的所有资源。

###### CPU 数据的释放时机

满足以下条件后，在约定的维护阶段执行：

- 没有仍然需要驻留的消费者。
- 没有任务需要继续读取该数据，或任务已持有独立的安全引用。
- 驻留策略允许驱逐。
- 数据可以恢复，或者明确允许丢弃。

###### GPU 数据的释放时机

除了上述条件，还需要考虑：

- 是否仍有已经准备好的渲染帧引用它。
- 是否仍有依赖资源引用它。
- 相关命令是否已经提交。
- 对于需要显式同步的回收和内存复用，GPU 是否已经完成对应工作。

因此我倾向于让 `kairos_asset` 负责通用的驻留判断和逻辑移除，`kairos_graphics` 负责 GPU 特有的安全回收。

在跨帧并行架构下，这些 System 还可以分别运行在 Main World 和 Render Context 的 ECS Schedule 中。

---

#### 七、用一张实际纹理走完驻留生命周期

假设我们现在加载 `demo_floor.png`，它的 CPU 像素策略是 `ReleaseWhenUnused`，GPU 表示采用 `Retain`。

| 阶段 | 逻辑 Handle 数量（示意） | CPU 像素需求 | CPU 像素 | GPU 纹理 |
|---|---:|---:|---|---|
| Material 引用纹理 | 1 | 0 | 未加载 | 未创建 |
| 渲染请求 GPU 表示 | 1 | 1 | 加载中 | 等待 |
| CPU 加载完成 | 1 | 1 | 驻留 | 准备中 |
| GPU 上传完成并解除像素需求 | 1 | 0 | 可驱逐 | 就绪 |
| 生命周期系统执行 | 1 | 0 | 已释放 | 驻留 |
| 打开 Texture Inspector | 2 | 1 | 重新加载 | 驻留 |
| Inspector 开始编辑 | 2 | 1 | 驻留 | 驻留 |
| 关闭 Inspector | 1 | 0 | 可驱逐 | 驻留 |
| 生命周期系统执行 | 1 | 0 | 已释放 | 驻留 |
| 最后一个 Material 释放 | 0 | 0 | 已释放 | 等待回收 |
| 在途帧完成使用 | 0 | 0 | 已释放 | 可回收 |

这里还有一个很容易忽略的细节。

**重新获取被驱逐的 CPU 数据，不应该自动被认定为资产内容发生了变化。**

否则会出现：

```text
打开 Inspector
    ↓
重新加载 CPU 像素
    ↓
发送 Modified
    ↓
重建 GPU Texture
    ↓
关闭 Inspector
    ↓
释放 CPU 像素
```

每次打开 Inspector 都让 GPU 资源重新创建，这显然不合理。

因此我们还需要区分：

| 事件 | 含义 |
|---|---|
| Asset Modified | 资产内容发生变化 |
| View Prepared | 某个运行时表示准备完成 |
| View Published | 某个运行时表示已经可以使用 |
| View Evicted | 某个运行时表示被驱逐 |
| Asset Removed | 逻辑资产值被移除 |

这些是领域语义上的区分，最终是否全部设计为独立的 ECS Message，可以后续再决定。

---

#### 八、我认为我们目前需要确定的关键设计

关于驻留，我推荐以下原则：

1. `Handle<Texture>` 保证逻辑资产的生命周期。
2. TexturePixels 和 GpuTexture 共享 Texture 的资产身份。
3. AssetView 可以独立驻留和驱逐。
4. 构造依赖通过 Prepare System 及就绪条件表达。
5. 消费者通过需求凭证声明持续使用需求。
6. 短期访问尽可能使用 ECS 借用机制。
7. 驻留策略决定无需求时是否继续保留数据。
8. 生命周期 System 统一在安全阶段执行回收。
9. 具体版本的实际寿命由其在途引用和后端规则保证。

不过，这里面还有一个直接影响使用体验的选择。

##### 驻留策略应该由谁制定？

###### A．由资产表示类型统一决定

例如：

```text
TexturePixels → ReleaseWhenUnused
GpuTexture    → Retain
Thumbnail     → Budgeted
```

同一种类型始终采用相同的策略。

###### B．由具体资产决定

例如在 Texture Inspector 中允许针对每张纹理配置：

```text
CPU Access
    ○ Keep Readable
    ○ Release After Upload
    ○ Load On Demand
```

不同纹理可以拥有不同策略。

###### C．分层策略

```text
AssetView 类型默认策略
          ↓
具体资产的配置覆盖
          ↓
运行时消费者的实际使用需求
          ↓
内存预算与安全回收条件
```

例如普通纹理默认上传后释放 CPU 数据，但某张地形高度图需要在游戏运行期间持续进行 CPU 采样，就可以单独设置为保留。

而编辑器 Inspector 即使面对一张配置为上传后释放的纹理，也可以临时申请 CPU 使用需求。

**我推荐 C。**

同时我建议先实现 `Retain` 和 `ReleaseWhenUnused` 两种最基础的策略，为延迟驱逐和内存预算管理保留扩展能力。没有必要为了第一轮渲染管线重构，就把完整的资源流送和内存预算系统一起实现。

你觉得这种**消费者声明需求、策略决定驻留、ECS System 负责回收**的机制是否符合你对 AssetSystem 的预期？

<a id="turn-15"></a>

### 第 15 轮　复用 Handle 与分层驻留策略

**用户**

1. 我觉得对于Inspector持有的需求，也不需要单独设计一个 request 吧？Inspector正常加载/get，拿到handle，有引用计数存在，自然不会被释放
2. C

**助手**

确定，驻留策略采用 **C，分层策略**。

关于第一点，我认为你的思路更符合现有 AssetSystem 的设计。之前提出的 `AssetViewRequest` 确实可能是一个重复抽象，因为 **Handle 本身就可以表达持续使用需求**。

不过这里有一个需要解决的问题：Inspector 和 Material 持有的 Handle，是否应该是同一种 Handle？

#### 一、为什么只使用 Handle<Texture> 还不够？

假设目前有一张地板纹理：

```text
Material ────────── Handle<Texture> ───┐
                                      ├── Texture
Inspector ───────── Handle<Texture> ───┘
```

此时 Texture 的强引用计数为 2。

当 Inspector 关闭后：

```text
Material ────────── Handle<Texture> ────── Texture
```

强引用计数变为 1。

但是 Material 只需要纹理的 GPU 表示，而 Inspector 需要访问 CPU 像素数据。

如果 CPU 像素的生命周期直接绑定 `Handle<Texture>` 的引用计数，那么只要 Material 还存在，CPU 像素就永远无法释放。

所以问题的关键在于：

**我们需要对不同的运行时表示分别进行引用计数。**

#### 二、直接复用 Handle 的设计思想

我建议取消独立的 `AssetViewRequest` 概念，让 AssetView 同样拥有 Handle。

```text
                    Texture Asset
                   AssetId<Texture>
                          │
         ┌────────────────┼────────────────┐
         ▼                ▼                ▼
      Texture        TexturePixels      GpuTexture
         │                │                │
   Handle<Texture>    ViewHandle       ViewHandle
                    <TexturePixels>   <GpuTexture>
```

使用者根据自己需要的数据获得对应的 Handle。

###### Material

```rust
pub struct Material {
    pub texture: Option<Handle<Texture>>,
}
```

保持逻辑资产引用。

###### Texture Inspector

```rust
struct TextureInspector {
    pixels: ViewHandle<TexturePixels>,
}
```

保持 CPU 像素表示的引用。

###### GPU 上传任务

```rust
struct TextureUploadTask {
    pixels: ViewHandle<TexturePixels>,
}
```

上传任务完成后自然 Drop。

###### GPU Material

```rust
struct GpuMaterial {
    texture: ViewHandle<GpuTexture>,
}
```

保持 GPU 纹理表示的引用。

这些都是普通的所有权关系，不需要消费者额外调用 `request()`、`release()` 或手动维护使用状态。

#### 三、甚至有没有必要单独设计 ViewHandle？

这是我觉得可以进一步简化的地方。

我们可以考虑让现有的 `Handle` 抽象同时支持 Asset 和 AssetView。

例如：

```rust
Handle<Texture>
Handle<TexturePixels>
Handle<GpuTexture>
```

使用体验完全一致。

```rust
let texture: Handle<Texture> = ...;

let pixels: Handle<TexturePixels> = ...;

let gpu_texture: Handle<GpuTexture> = ...;
```

但是底层需要保持 C-B 已经选择的共享身份语义。

```text
Handle<Texture>
    └── AssetId<Texture>

Handle<TexturePixels>
    └── AssetId<Texture>

Handle<GpuTexture>
    └── AssetId<Texture>
```

三个 Handle 共享来源资产身份，分别维护自己的表示引用计数。

这里有一个技术上的取舍。

当前 `Handle<A>` 要求 `A: Asset`，而且 `id()` 返回 `AssetId<A>`。如果需要实现上述设计，就需要调整现有 Handle 的类型约束和身份关联机制。

因此有两条实现路线。

| 对比项 | 独立 ViewHandle | 统一 Handle |
|---|---|---|
| 使用方式 | `ViewHandle<GpuTexture>` | `Handle<GpuTexture>` |
| 现有 Asset API 改动 | 小 | 较大 |
| 类型语义 | 明确区分资产与表示 | 统一资源引用体验 |
| 底层引用计数机制 | 可以复用 | 可以复用 |
| 泛型约束复杂度 | 较低 | 较高 |
| 对现有模块的影响 | 较小 | 需要仔细评估 |

我倾向于**先确定统一的 Handle 行为语义，底层尽量复用现有机制**。至于是否统一成一个 Rust 类型，可以在设计类型系统时再决定。

另外还有一个细节，当前 `Assets<T>::get()` 返回的是 `Option<&T>`，不会增加引用计数。只有获得强 Handle 才能维持跨帧生命周期。我建议保留这种区别，避免临时查询产生额外的引用计数开销。

#### 四、采用 Handle 后，驻留管理会简单很多

以一张实际纹理为例。

假设：

- `TexturePixels` 的策略为 `ReleaseWhenUnused`。
- `GpuTexture` 的策略为 `Retain`。
- Material 正在引用这张纹理。

| 操作 | Texture 逻辑引用 | CPU 表示引用 | GPU 表示引用 | CPU 像素状态 |
|---|---:|---:|---:|---|
| Material 加载纹理 | 1 | 0 | 0 | 待准备 |
| GPU 上传开始 | 1 | 1 | 0 | 驻留 |
| GPU 上传完成，GPU 材质持有纹理 | 1 | 0 | 1 | 可释放 |
| 生命周期系统执行 | 1 | 0 | 1 | 已释放 |
| Inspector 打开 | 1 | 1 | 1 | 重新加载 |
| Inspector 持续编辑 | 1 | 1 | 1 | 驻留 |
| Inspector 关闭 | 1 | 0 | 1 | 可释放 |
| 生命周期系统执行 | 1 | 0 | 1 | 已释放 |

表中的引用计数只展示各类型的直接消费者，省略内部保活关系。

整个过程中，Inspector 只需要正常获取和持有 Handle，关闭时通过 Rust 的 Drop 自动解除引用。

驻留系统也不需要知道 Inspector 的存在。

#### 五、谁负责判断和执行释放？

现在就可以直接参考现有 AssetSystem 的生命周期机制了。

```text
消费者持有 Handle
        │
        ▼
最后一个强 Handle 被 Drop
        │
        ▼
发送 DropEvent
        │
        ▼
track_asset_views::<V>
        │
        ▼
检查是否仍有有效引用
        │
        ▼
检查 ResidencyPolicy
        │
        ├── Retain
        │      └── 保留
        │
        ├── ReleaseWhenUnused
        │      └── 进入回收流程
        │
        ├── ReleaseAfter
        │      └── 进入空闲等待
        │
        └── Budgeted
               └── 进入可驱逐集合
```

现有的 [Assets::track_assets](../../kairos_asset/src/assets.rs#L483) 已经存在类似的 DropEvent 处理机制。

所以我们应该尽可能复用这一套基础设施。

同时还需要注意两点：

- 表示的强 Handle 应当能够维持来源资产身份有效，避免来源槽位被提前回收。
- 在途任务和渲染帧需要持有具体版本的数据引用，避免热更新后旧版本被提前释放。

这里要区分**逻辑表示的 Handle**和**某一次具体版本的数据所有权**。前者可以跟随资产更新，后者保证正在进行的任务依然能够安全完成。

#### 六、目前确定的分层驻留策略

你选择了 C，我建议将它具体化为以下四层。

| 层级 | 决定的内容 | 示例 |
|---|---|---|
| 类型默认策略 | 某种表示默认如何驻留 | TexturePixels 默认用完释放 |
| 资产配置 | 某个具体资产的特殊需求 | 高度图永久保留 CPU 像素 |
| Handle 引用 | 当前是否有消费者正在使用 | Inspector 持有 CPU 表示 |
| 运行环境策略 | 空闲资源何时回收 | 内存预算、延迟驱逐 |

其中最重要的约束是：

**驻留策略只能决定没有强引用的数据是否继续保留，不能擅自驱逐仍有有效使用需求的数据。**

这样消费者只需要管理自己的 Handle，资产系统负责统一处理其余工作。

---

#### 七、接下来有一个更基础的设计问题

既然 AssetView 也可以拥有 Handle，并且需要复用：

- 引用计数。
- DropEvent。
- 存储。
- 驻留策略。
- 异步加载。
- 生命周期跟踪。
- 变更通知。

那么我们就需要重新思考 **Asset 与 AssetView 在底层究竟应该是什么关系**。

我目前想到两种设计。

###### A．AssetView 是独立于 Asset 的概念

```rust
Asset
Assets<T>
Handle<T>

AssetView
AssetViews<T>
ViewHandle<T>
```

两套上层接口，共用底层存储、引用计数和生命周期基础设施。

###### B．Asset 与 AssetView 共享更底层的通用抽象

```text
             通用运行时存储与引用机制
                        │
              ┌─────────┴─────────┐
              ▼                   ▼
            Asset              AssetView
              │                   │
       独立资产身份          继承来源资产身份
       支持文件加载          支持运行时派生
       支持资产依赖          支持独立驻留
```

对外尽量保持统一的体验。

```rust
Handle<Texture>
Handle<TexturePixels>
Handle<GpuTexture>
```

内部通过类型关联确定身份来源和存储方式。

**我目前更倾向于 B。** 因为这次我们已经明确 AssetView 是 AssetSystem 的通用能力，而且二者的生命周期机制高度相似，值得提炼共同基础设施。

但我不希望因此把现在简洁的 `Asset` Trait 改造成一个拥有大量关联类型和复杂泛型约束的超级 Trait。

我认为下一步应该重点讨论这个类型关系，以及是否能够在尽量不影响现有 Asset API 的情况下，实现统一的 Handle 体验。

<a id="turn-16"></a>

### 第 16 轮　共享底层抽象与开工确认

**用户**

B
我觉得我们讨论的差不多了，先把我们的讨论完整的保存为文档
你觉得我们现在能开工了吗？如果能的话我会在新的对话里开工

> **归档说明**　以下行数、分期和开工建议均对应拆分前的合并稿。链接已改指两篇专题。[第 17 轮](./render-pipeline-refactor-conversation.md#turn-17)将可开工范围收窄到 AssetSystem 扩展。

<details>
<summary>展开第 16 轮原答复（整体开工建议已修正）</summary>

**助手进度**

我会用 `kairosengine-docs-ai-handoff` 技能整理这次讨论，保留逐轮对话，把已确认的选择和仍待验证的设计分开写，再给出新对话可以从哪里开工的判断。此次只改文档。

**助手进度**

交接页已把每次选项对应的问题列清楚，最后的 B 也已记为 Asset 和 AssetView 共用底层机制。我会继续把八轮用户消息和七轮完整答复与原会话逐条对照，确保早期方案和后来修正的理由都保留下来。

**助手**

**可以开工了。** 我认为目前的讨论已经足够支撑第一轮实施，剩余的技术细节可以在具体设计和实现过程中验证。

#### 文档已完整保存

- [AssetSystem 扩展](./asset-system-extension-conversation.md) · [渲染管线重构](./render-pipeline-refactor-conversation.md)
- [当前渲染管线流程图与架构图](../research/render-pipeline-current.md)
- [前期 M3 渲染管线讨论](m3-render-pipeline-conversation.md)

本次归档共 4585 行，保留了第 9～16 轮完整讨论、方案演变、代码示例及最终选择，已核对原始对话和文档链接。

#### 建议的实施顺序

| 阶段 | 内容 |
|---|---|
| M0 | 整体架构设计、模块边界与迁移计划 |
| M1 | AssetView、统一 Handle、版本与驻留机制 |
| M2 | GPU 资产派生、准备、发布与回收 |
| M3 | GraphicsGraph 重构为完整 FrameGraph |
| M4 | Prepare、Execute、Pipeline 特化与缓存 |
| M5 | 独立渲染执行环境与跨帧并行 |
| M6 | 编辑器集成、运行时热更新和性能验证 |

以上是建议分期，尚未正式确定。

我建议在新对话里直接使用下面这段话开工：

> 阅读 [原合并文档（现已拆分）](./render-pipeline-refactor-conversation.md) 及其关联文档。我们正式开始渲染管线重构，先完成整体架构设计、模块边界和分阶段实施计划，然后从 AssetSystem 的运行时表示、统一 Handle 和驻留机制开始实施。设计风格参考现有 ECS 和 AssetSystem。

本次没有修改任何引擎代码，可以放心在新对话中继续。

</details>

**后续**　[第 17 轮重新评估渲染架构的讨论程度](./render-pipeline-refactor-conversation.md#turn-17) · [第 18 轮决定拆分文档](./render-pipeline-refactor-conversation.md#turn-18)
