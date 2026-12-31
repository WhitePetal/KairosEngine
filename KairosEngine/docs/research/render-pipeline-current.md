# KairosEngine 渲染管线现状

源码基线 `ddf23cc2` · 以 [kairos_editor_app](../../kairos_editor_app/src/main.rs#L86) 的 Game 面板为例。两张图记录当前实现，供[渲染管线重构讨论](../ai/m3-render-pipeline-conversation.md)对照。时序来自源码走读，未做 GPU 抓帧。

## 1. 一次重绘如何到达屏幕

实线表示本次重绘的调用或数据流，虚线表示跨帧传递。Game 与 egui 两列展示各自的依赖，列的位置不代表 GPU 执行顺序。

```mermaid
flowchart TB
    R["winit · RedrawRequested"] --> U["Engine.update · Main 调度<br/>First → PreUpdate → 固定步驱动 → Update → PostUpdate"]
    U --> V["Extract · 重置 CameraView<br/>按视图计算 VP 和 DrawCommand"]
    U --> E["Extract · 收集图形资产事件<br/>Modified / Removed"]
    V --> L["Last · 结束本次更新"]
    E --> L
    L --> S{"取得 SurfaceTexture？"}
    S -->|失败| X["按错误处理，跳过本次绘制"]
    S -->|成功或次优| H["建立窗口纹理视图和编码器<br/>EditorLayer.render · 轮询句柄，生成 UI 图元"]
    H -->|尺寸有效时追加| G["Game 命令 · 离屏颜色和深度<br/>RenderPass → BindAttachmentToEgui"]
    H -->|最后追加| I["egui 命令 · 窗口颜色附件<br/>RenderPass → OutputToFrameBuffer"]
    G --> B["GraphicsGraph.build<br/>各命令内连边 → 合图 → 尝试合并 Pass<br/>从出度为零的节点回溯裁剪 → 实例分组"]
    I --> B
    B --> P["RenderPipeline.present<br/>消费事件并清缓存 → 准备附件<br/>从终点反向 DFS，按发现顺序压栈再弹出"]
    P -->|有 Game 命令| D["Game Pass · 从 World 读取资产<br/>按需创建 GPU 资源 → 编码 draw_indexed"]
    D --> T["把离屏颜色视图注册到 egui<br/>通过 oneshot 回传句柄"]
    T -.->|后续 UI 轮询| H
    P --> A["egui Pass · 更新纹理和缓冲<br/>使用已收到的句柄绘制到窗口"]
    A --> F["OutputToFrameBuffer<br/>记录待释放的 egui 纹理 ID"]
    T --> Q["Queue.submit → 收集校验错误<br/>pre_present_notify → Queue.present"]
    F --> Q
    Q --> N["释放待回收的 UI 纹理，申请下次重绘"]
    X --> W["申请下次重绘"]
    classDef runtime fill:#e6efff,stroke:#527bc1,color:#16395e
    classDef assets fill:#fff1da,stroke:#ba7821,color:#6b400c
    classDef game fill:#dcf5ec,stroke:#2c8973,color:#134f42
    class R,U,L,S,H,B,P,Q,N runtime
    class E,D assets
    class V,G,T game
```

- **帧边界**　[redraw](../../kairos_engine/src/runtime.rs#L294) 先执行 [Main 调度](../../kairos_engine/src/schedule.rs#L171)，再获取窗口纹理。获取失败时，已收集的事件留待下一次 `present`。暂停和停止通过[虚拟时钟](../../kairos_editor_app/src/app.rs#L1528)控制，重绘循环仍可继续。
- **跨帧显示**　[GameViewHost](../../kairos_editor_app/src/game_view.rs#L55) 在[编辑器绘制 UI 前](../../kairos_editor_app/src/app.rs#L1428)轮询句柄。[本次绑定](../../kairos_graphics/src/render_pipeline.rs#L532)发生在 UI 图元生成之后。连续成功渲染时，第 N 帧的 Game 结果通常由第 N+1 帧 UI 采样。无有效相机时只清屏，尺寸为零时省略 Game 命令。
- **图的边界**　[宿主](../../kairos_editor_app/src/host.rs#L468)先追加可选 Game 命令，再追加 egui 命令。[建图](../../kairos_graphics/src/graphics_graph/graph.rs#L39)为每条命令分别跟踪颜色附件的前次写入，合图时搬移已有边。两条命令之间没有本帧的 Game → egui 采样边。[执行器](../../kairos_graphics/src/render_pipeline.rs#L464)按反向 DFS 的发现栈处理节点。窗口颜色附件直接引用 Surface，输出节点只收集待释放的纹理 ID。

## 2. 模块职责与数据依赖

实线表示调用或产物传递，虚线表示从 World 读取数据或跨帧回传。图中的执行、准备和缓存都在同一个 `RenderPipeline` 内。

```mermaid
flowchart TB
    Runner["kairos_engine · EngineRunner<br/>持有 Engine、Layer 和 RenderPipeline"]
    subgraph World["Engine.world · ECS 与资产"]
        ECS["变换、相机、LODMesh、材质引用"] --> Extract["kairos_graphics · Extract"]
        Extract --> Views["CameraView · GameView · SceneView<br/>VP 矩阵、尺寸与绘制列表"]
        Server["kairos_asset · AssetServer<br/>后台加载，主线程写入"] --> Stores["Assets · Mesh / Material / ShaderAsset / Texture"]
        Stores -->|资产消息| Events["Extract · GraphicsAssetEvents"]
    end
    Runner -->|update| ECS
    Runner -->|render| Layer["kairos_editor_app · EditorLayer<br/>GameViewHost 与 egui"]
    Views -.->|GameView 与 CameraView| Layer
    Layer -->|GraphicsCommand 列表| Graph["kairos_graphics · GraphicsGraph.build<br/>节点、边、附件描述、VP、实例批次"]
    subgraph Pipeline["kairos_graphics · RenderPipeline"]
        Exec["present · 附件与节点调度"] --> Pass["handle_render_pass_node<br/>解析资产、准备资源、编码绘制"]
        Exec --> Invalidate["invalidate_caches"]
        Invalidate -->|移除旧条目| Cache["纹理绑定、Mesh 缓冲、wgpu 管线"]
        Pass -->|查询或创建| Cache
        Pass --> UI["egui_wgpu · Renderer"]
        Exec -->|注册离屏视图| UI
    end
    Runner -->|获取 Surface 并调用 present| Exec
    Graph -->|GraphicsGraph| Exec
    Events -.->|取走变更集合| Invalidate
    Stores -.->|按句柄取值| Pass
    UI -.->|经绑定节点回传纹理句柄| Layer
    Pass --> GPU["wgpu · Device / CommandEncoder / Queue / Surface"]
    UI --> GPU
    GPU --> Screen["窗口"]
    classDef runtime fill:#e6efff,stroke:#527bc1,color:#16395e
    classDef assets fill:#fff1da,stroke:#ba7821,color:#6b400c
    classDef game fill:#dcf5ec,stroke:#2c8973,color:#134f42
    class Runner,Graph,Exec,GPU,Screen runtime
    class Server,Stores,Events,Invalidate,Cache assets
    class ECS,Extract,Views,Layer,UI game
```

[提取系统](../../kairos_graphics/src/extract.rs#L36)为 Scene 和 Game 分别生成数据。[DrawCommand](../../kairos_graphics/src/drawer.rs#L38)保存网格句柄、材质句柄和变换矩阵。[实例合批](../../kairos_graphics/src/graphics_graph/graph.rs#L296)在每个 Pass 内按 Mesh 与 Material 分组。[执行 Pass](../../kairos_graphics/src/render_pipeline.rs#L609)时仍直接读取同一个 World 的资产。缺少必要资产时跳过该批，其他批次继续。

旧入口 [kairos_editor](../../kairos_editor/src/host.rs#L151) 也使用同一运行时，可以追加 [Scene 与 Gizmo](../../kairos_editor/src/ui/scene_window.rs#L358)、[Game](../../kairos_editor/src/ui/game_window.rs#L174)、[材质预览](../../kairos_editor/src/ui/inspector/material.rs#L1269)和[网格预览](../../kairos_editor/src/ui/inspector/mesh.rs#L481)等命令。上图的宿主只画出 M3 讨论使用的 `kairos_editor_app`。

## 沿图追踪一次地板纹理重载

[Demo 地板](../../kairos_engine/src/kairos_game.rs#L196)使用 [demo_floor.mat](../../res/materials/demo_floor.mat)，其纹理 GUID 对应 [demo_floor.png.meta](../../res/textures/demo_floor.png.meta)。以下假定纹理已有存活句柄，重载成功且覆盖现有值。

1. [AssetServer.reload](../../kairos_asset/src/server.rs#L893) 启动后台工作并返回。PreUpdate 处理结果，[写入原槽位](../../kairos_asset/src/server/info.rs#L729)后排入 [Modified 事件](../../kairos_asset/src/assets.rs#L339)。
2. [PostUpdate 刷出消息](../../kairos_asset/src/install.rs#L471)，[Extract 收集变更 ID](../../kairos_graphics/src/asset_events.rs#L64)。[present 开头](../../kairos_graphics/src/render_pipeline.rs#L357)消费变更，移除旧纹理绑定。
3. [使用它的批次](../../kairos_graphics/src/render_pipeline.rs#L805)查询纹理缓存，未命中时[上传各级 Mip、创建采样器和绑定组](../../kairos_graphics/src/render_pipeline.rs#L1285)。如果没有批次使用它，缓存可以一直为空。材质相关的 [GPU 校验结果](../../kairos_graphics/src/render_pipeline.rs#L567)在提交后才处理。

| 发生 Modified 或 Removed 的类型 | [失效处理](../../kairos_graphics/src/render_pipeline.rs#L1110) | 后续使用 |
| --- | --- | --- |
| Texture | 按 Texture ID 移除绑定组和布局 | 使用时再建，纹理变更本身不清 Pipeline |
| ShaderAsset | 移除引用该 Shader ID 的所有管线 | 按 Shader ID 与 RenderState 查找管线 |
| Mesh | 按 Mesh ID 移除顶点和索引缓冲 | 使用时上传 |
| Material | 清除对应材质的错误和未就绪记录 | 重新读取材质，按当前引用与状态查缓存 |

后续讨论可以分别定位三个时点，即 CPU 资产写回、GPU 绑定重建、Game 面板采样。当前链路没有把三者合并成一次 Apply 的就绪回执。另可对照 [PipelineKey](../../kairos_graphics/src/render_pipeline.rs#L54) 和 [create_pipeline 的实际输入](../../kairos_graphics/src/render_pipeline.rs#L836)，检查纹理布局、颜色格式和深度状态变化时的复用条件。
