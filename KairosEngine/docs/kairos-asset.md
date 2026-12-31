# 从一块地板读懂 kairos_asset

打开 [KairosGame::new](../kairos_engine/src/kairos_game.rs#L182)，看相邻的三次请求。地板的几何体由代码生成，直接用 `Assets<Mesh>::add` 放进内存。球的网格和地板的材质已经存在于项目里，游戏只写它们的 GUID，交给 `AssetServer::try_load_ref` 加载。

先记住这条分工。**项目目录负责找到文件，AssetServer 负责安排加载，Assets<T> 保存值，Handle<T> 让调用方持有它。** 如果只想看懂一次加载，先读前两张图。

## 1　架构图 · 谁持有什么

图中实线表示调用、持有或数据流，虚线表示注册或查询关系。

```mermaid
flowchart TB
    Game["游戏 / 编辑器<br/>持有 Handle&lt;T&gt;"]
    Host["kairos_engine<br/>安装调度与项目解析器"]
    Graphics["kairos_graphics 等类型提供方<br/>注册类型、加载器和视图"]
    subgraph Core["kairos_asset · 通用机制"]
        direction TB
        Catalog["项目目录 AssetCatalog<br/>GUID + 稳定类型 → 路径"]
        Server["AssetServer<br/>发起、复用、重载"]
        Info["AssetInfos<br/>句柄索引、请求顺序、依赖状态"]
        IO["AssetSource / AssetReader<br/>读文件与 .meta"]
        Loader["AssetLoader + LoadContext<br/>生成值，声明依赖"]
        Drain["handle_internal_asset_events<br/>在 World 中接收结果"]
        Store["Assets&lt;T&gt;<br/>每种类型一份值仓库"]
        Views["AssetViews&lt;V&gt;<br/>按源 ID 独立发布表示"]
        Server -. "通过解析器查引用" .-> Catalog
        Server --- Info
        Server -->|"启动 IO 任务"| IO
        IO -->|"字节与设置"| Loader
        Loader -->|"内部结果队列"| Drain
        Drain -->|"更新状态"| Info
        Drain -->|"写入成功值"| Store
        Views -. "核对源版本" .-> Store
    end
    Host -. "install" .-> Server
    Graphics -. "注册具体实现" .-> Loader
    Game -->|"引用或路径"| Server
    Server -->|"立即返回句柄"| Game
    Game -. "凭句柄取值" .-> Store
    Store -->|"变更事件"| Producer["图形系统等视图生产者"]
    Producer -->|"发布像素、GPU 绑定等"| Views
```

**启动时只接线。** [build_world](../kairos_engine/src/engine.rs#L143) 把阶段名交给 [install](../kairos_asset/src/install.rs#L247)，再由 [project_assets::install](../kairos_engine/src/project_assets.rs#L107) 扫描项目、安装解析器。各类型所属的 crate 调用 [init_asset、init_asset_view 和 register_asset_loader](../kairos_asset/src/install.rs#L434)。扫描目录时读取项目记录，具体值等到请求时再加载。

| 你手里的东西 | 可以用它做什么 | 地板示例 |
| --- | --- | --- |
| `AssetGuid` / `AssetRef` | 跨运行保存身份 / 引用。引用只含 GUID，期望类型由加载方提供 | 地板材质的 GUID 以 `44233efd` 开头 |
| `AssetPath` | 在指定的 AssetSource 中定位文件，可附加 `#label` | `res/materials/demo_floor.mat` |
| `Handle<T>` | 持有或指向运行时对象。强句柄保活，`Uuid` 形式不保活 | `floor_material` 可以在加载完成前传给组件 |
| `AssetId<T>` | 在运行时查值。路径加载使用带代数的槽位，槽位复用后旧 ID 失效 | `floor_material.id()` |
| `LoadRequestId` / `AssetRevision` | 前者判断哪个请求更新，后者标记已接受的内容版本 | 重载发出时已有新请求号，成功替换后才有新内容版本 |

## 2　加载流程图 · 为什么拿到句柄还读不到值

以有效、已注册类型的普通路径为例。直接调用 `load::<T>(path)` 可以从图中的路径入口开始。

```mermaid
flowchart TD
    Ref["try_load_ref · 例如 Material"] --> Resolve{"目录里有这个 GUID<br/>且类型匹配？"}
    Resolve -->|"否，或未安装解析器"| Error["同步返回错误<br/>尚未创建句柄"]
    Resolve -->|"是"| Path["load · 当前路径"]
    Path --> Lookup{"同一路径和 Rust 类型<br/>已在加载或加载完成？"}
    Lookup -->|"是"| Existing["复用句柄，不再派发任务"]
    Lookup -->|"否，含失败后重试"| Start["取得强句柄并启动任务"]
    Start --> Caller["调用方立即得到 Handle"]
    Start --> Meta{"后台任务读取 .meta"}
    Meta -->|"Load"| Named["按名称选加载器和设置"]
    Meta -->|"缺失或无动作"| Default["按类型和扩展名匹配默认配置"]
    Meta -->|"Process / Ignore / 读错"| Fail["内部 Failed"]
    Named & Default --> Decode["加载器读字节，LoadContext 收集依赖"]
    Decode -->|"出错"| Fail
    Decode -->|"成功"| Success["内部 Loaded"]
    Fail & Success --> Accept{"PreUpdate 接收结果<br/>请求仍有效？"}
    Accept -->|"过期"| Drop["丢弃，不覆盖新结果"]
    Accept -->|"有效失败"| Failed["标记 Failed，发送失败消息"]
    Accept -->|"成功且仍有强句柄"| Loaded["插入 Assets，更新依赖图"]
    Accept -->|"成功但目标已释放"| Drop
    Loaded --> Ready{"自身、直接及递归依赖<br/>都已加载？"}
    Ready -->|"是"| Signal["本批复核后发送 LoadedWithDependencies"]
    Ready -->|"还有依赖在加载"| Wait["等待依赖结果向上传播"]
    Wait --> Ready
    Ready -->|"依赖失败"| DepFail["对应依赖状态为 Failed<br/>本体仍可能可读"]
```

跟代码时，先看 [try_load_ref](../kairos_asset/src/server.rs#L351) 和 [复用判断](../kairos_asset/src/server/info.rs#L87)，再跳到 [后台任务](../kairos_asset/src/server.rs#L579)、[选择加载器](../kairos_asset/src/server.rs#L771) 和 [接收结果](../kairos_asset/src/server.rs#L1845)。任务跑在 `kairos_tasks::IoTaskPool`，可以跨帧完成。只在后台等待而不推进 World 的调度，结果就无法入库。

### 一帧内谁先运行

| 当前引擎阶段 | 做什么 | 能观察到什么 |
| --- | --- | --- |
| PreUpdate · 接收 | [处理内部结果](../kairos_asset/src/server/info.rs#L707)，成功时写入值，更新依赖状态，本批结束再复核就绪项 | 本体可读。就绪时直接写 `LoadedWithDependencies`，接受失败时直接写类型化和无类型失败消息 |
| PreUpdate · 跟踪 | [track_assets](../kairos_asset/src/assets.rs#L503) 消费最后一个强句柄的释放通知，再做视图维护 | 确认没有替代句柄后回收，排队 `Unused`，有值时再排队 `Removed` |
| PostUpdate · 变更 | [asset_events](../kairos_asset/src/assets.rs#L521) 批量发出仓库积累的事件 | 首次插入为 `Added`，替换为 `Modified`，还有上述释放事件 |
| PostUpdate · 图形 | [prepare_pixels → prepare_gpu](../kairos_graphics/src/texture/views.rs#L105) 排在资产事件系统之后 | 可用的像素与 GPU 绑定各自发布 |

因此，别假定消费者总会先收到 `Added` 再收到 `LoadedWithDependencies`。没有依赖的资产可以在同一帧先写入就绪消息。

## 3　依赖图 · 地板材质什么时候算加载完

打开 [demo_floor.mat](../res/materials/demo_floor.mat)，对照 [材质身份](../res/materials/demo_floor.mat.meta)、[着色器身份](../res/shaders/demo.wgsl.meta) 与 [贴图身份](../res/textures/demo_floor.png.meta)。图中只显示 GUID 的前八位。

```mermaid
flowchart TB
    M["demo_floor.mat · 44233efd<br/>MaterialLoader"]
    M -->|"shader 引用"| S["demo.wgsl · 15a23faf<br/>ShaderLoader"]
    M -->|"texture 引用"| T["demo_floor.png · 8f5a0f78<br/>TextureAssetLoader"]
    M -->|"本体含两个句柄"| A["Assets&lt;Material&gt;"]
    S --> B["Assets&lt;ShaderAsset&gt;"]
    T --> C["Assets&lt;Texture&gt;"]
    A & B & C --> D{"本体和整棵依赖树都成功？"}
    D -->|"是"| E["材质 LoadedWithDependencies"]
    C -. "图形系统另行准备" .-> V["TexturePixels / GpuTexture"]
```

[MaterialLoader](../kairos_graphics/src/material.rs#L96) 调用 [LoadContext::try_load_ref](../kairos_asset/src/loader.rs#L728) 取得两个句柄。它可以先构造材质，也可能是子项先完成。若贴图 GUID 根本解析不了，材质加载器直接报错。若 GUID 能解析、PNG 解码后来失败，材质本体可能已经在仓库里，但依赖失败。

排查时按问题选择查询，以下变量沿用示例的类型，`materials` 是 `Assets<Material>`。

- **能读到材质吗？** 看 `materials.get(&floor_material)`。成功只说明仓库里有值。
- **哪个环节还没完成？** 看 `server.get_load_states(&floor_material)`，依次返回自身、直接依赖、递归依赖的状态。整体判断用 `server.is_loaded_with_dependencies(&floor_material)`。
- **这张纹理有当前版本的 GPU 绑定吗？** 看 `gpu.snapshot(texture.id())` 是否存在，再将快照的 `revision()` 与 `textures.revision(texture.id())` 中的版本比较。这里的 `texture` 是材质里的强句柄。

还有一种依赖只记录加载器读取过的路径和哈希，例如 [read_asset_bytes](../kairos_asset/src/loader.rs#L595)。它能用于监听输入变化、触发重载或重新加工，不参与上图的句柄就绪判断。

## 4　视图流向图 · 为什么一张 PNG 有三种类型

```mermaid
flowchart TD
    File["demo_floor.png + .meta"] --> Decode["TextureAssetLoader<br/>解码并保留 PNG 字节和首份像素"]
    Decode --> Source["Assets&lt;Texture&gt;<br/>逻辑纹理，源 ID 与内容版本"]
    Source -->|"Added / Modified，移出首份像素"| CPU["AssetViews&lt;TexturePixels&gt;<br/>CPU 可读的各级 mip"]
    Source -->|"像素已回收又有需求"| Recover["从保留的 PNG 字节重新解码"]
    Recover -->|"通过版本校验"| CPU
    CPU -->|"设备可用，版本匹配，上传成功"| GPU["AssetViews&lt;GpuTexture&gt;<br/>GPU 绑定"]
    CPU -->|"像素快照"| Editor["检查器等 CPU 消费者"]
    GPU -->|"绑定快照"| Render["渲染消费者"]
```

[源加载器](../kairos_graphics/src/texture.rs#L232) 在首次加载时已经解码。[像素准备](../kairos_graphics/src/texture/views.rs#L123) 移交这些像素，[GPU 准备](../kairos_graphics/src/texture/gpu.rs#L68) 只上传匹配当前源版本的像素。三个仓库通过同一个 `AssetId<Texture>` 对齐。持有材质会保活纹理，但默认 PNG 的 CPU 像素在无人需要时可以单独释放，GPU 绑定可以继续保留。

[AssetViews](../kairos_asset/src/view.rs#L129) 有三个值得分开看的操作。消费者用 `get_handle` 表达持续需求并保活源。生产者用 `begin` 记录源版本，`publish` 拒绝过期版本或已被替代的尝试。消费者用 `snapshot` 固定某次发布，即使随后发生替换或回收，手里的快照依然有效。可对照 [地板贴图的恢复测试](../kairos_graphics/src/material/test/texture_views.rs#L102)。

## 5　热重载时序图 · 连续保存两次会怎样

以下是监听开启、同一张已加载贴图仍被持有时，第二次请求先完成的一种顺序。同一批里同一路径只重载一次，图中的两次修改分属两批。A 和 B 是示意请求号。

```mermaid
sequenceDiagram
    participant F as 文件监听
    participant S as AssetServer
    participant Q as 后台任务
    participant W as PreUpdate
    participant T as Assets 中的纹理
    F->>S: 收到 PNG 或 .meta 修改
    S->>Q: 重载 A，记录目标句柄与请求号
    Note over S,T: 旧值继续可读
    F->>S: 又一次修改
    S->>Q: 重载 B，更新最新请求号
    Q-->>W: B 成功，进入内部队列
    W->>T: 接受 B，替换同一 ID 的值
    Note over W,T: 新版本，排队 Modified
    Q-->>W: A 晚到，成功或失败
    W->>W: A 早于 B，丢弃
```

三个地方分别防止三种错误。[槽位代数](../kairos_asset/src/index.rs) 防止旧 ID 命中新对象，[请求号](../kairos_asset/src/server/info.rs#L110) 防止旧任务覆盖新请求，[视图版本与尝试校验](../kairos_asset/src/view.rs#L185) 防止旧像素覆盖新内容。如果最新的重载本身失败，[失败路径](../kairos_asset/src/server/info.rs#L973) 会更新状态并通知等待者，但不会主动删除仓库里的旧值。

## 6　导入与加工 · 何时才需要看 processor

```mermaid
flowchart TB
    subgraph Project["项目导入 · 以现有球体为例"]
        GLB["Ball.glb"] --> Import["import_source<br/>识别并物化子资产"]
        Import --> Record["Ball.glb.meta<br/>import_record，动作 Ignore"]
        Import --> Mesh["Ball.Sphere.mesh + .meta<br/>独立 GUID，动作 Load"]
        Mesh -->|"项目引用解析后"| Load["MeshLoader → Assets&lt;Mesh&gt;"]
    end
    subgraph Bake["显式加工 · 可选路径"]
        Source["配置了 Process 的输入"] --> Process["AssetProcessor 驱动 Process"]
        Process --> Out["Library/imported_assets/Default<br/>派生文件及 Load 元数据"]
        Out --> Reader["Processed 模式读取产物"]
    end
```

- **导入**生成能被项目引用的独立资产。[源账本](../res/models/Ball.glb.meta) 的 `mesh/0` 帮助重导入匹配，[网格记录](../res/models/Ball.Sphere.mesh.meta) 才声明该资产的身份。它与加载器临时产出的 `path#label` 是两个概念。重导入如何处理双方修改，见 [import.rs](../kairos_asset/src/import.rs#L1243)。
- **默认运行**使用 `Unprocessed`，直接读规范资产。地板 PNG 的动作是 `Load`，球体 GLB 的动作是 `Ignore`。这两个例子都不要求先跑 bake。
- **显式加工**由 [bake_world / run_bake](../kairos_engine/src/asset_pipeline.rs#L74) 等入口开启。[AssetProcessor](../kairos_asset/src/processor/asset_processor.rs#L900) 遇到 `Process` 执行加工，`Load` 复制，`Ignore` 跳过。[安装逻辑](../kairos_asset/src/install.rs#L290) 还区分边加工边读和只读预制产物。前一种用受控读取器等待写入完成。

延伸阅读：[模块术语](../kairos_asset/CONTEXT.md) · [公开 API](../kairos_asset/src/lib.rs) · [项目身份和运行时产物边界](adr/0022-single-meta-and-runtime-artifacts.md)。
