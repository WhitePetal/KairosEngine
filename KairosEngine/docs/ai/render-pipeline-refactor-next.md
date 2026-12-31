# 下一会话 · RenderPipeline 与 ECS 如何协作

2026-12-31 · 源码复核至 `b0ff4913` · [决策速查](./render-pipeline-refactor-conversation.md) · [第 27 轮停下的位置](./render-pipeline-refactor-conversation.md#turn-27) · [可独立开工的图核心](../plan/render-pipeline-refactor/README.md)

## 直接接续的提问

> 继续讨论 KairosEngine 渲染管线重构，先讨论架构。GraphicsGraph 的建图入口已确定。请用 Game 和 Scene 同帧渲染的例子，对比独立 RenderPipeline Trait、单个 ECS System、由 Plugin 组织多个 System 三种方式。Scene 要复用游戏的场景绘制，再追加 Gizmo 和 Outline。分别写出调用关系、数据所有权和 Rust 接口草图，说明谁创建图、谁录制、谁提交、谁编译，以及是否确实需要 RenderPipeline Trait。先对齐这个问题，暂不编码。

前一轮助手倾向 Plugin 组织多个 System，用户尚未选择。已经同意的分工是 ECS 参与数据准备和扩展，管线显式组织渲染，图负责资源依赖、编译与计划。此处要决定的是谁提供这段可复用的渲染逻辑，以及它如何在 Kairos 自己的 ECS 中运行。

## 已经可以依赖的决定

- 游戏通常由一条管线组织多个 Camera。内置与自定义管线共享公开图形抽象。编辑器 View 可以独立录制。管线资产化暂缓。
- `GraphicsGraph` 直接创建、收集多个独立的 `GraphicsCommand`，全帧统一编译成 `CompiledGraph`。不引入 `GraphicsFrame`。每条 Command 只提交一次。跨帧复用留给未来的 `GraphicsBundle`。
- B2 先声明访问，再同步录制抽象指令，延后 GPU 编码。高层场景绘制与低层指令共存。具体存储方式和扩展机制未定。
- 资源版本内外一致。读用共享借用，写消耗旧版本并返回新版本。录制后由图追踪实际 GPU 依赖。无法安全保留旧内容时由开发者显式复制。图不得擅自增加 GPU 操作。
- RenderQueue 允许关闭排序。保持顺序、允许重排和启用合批是不同选择。移动端的实际收益需测量。图编译后可以展开绘制，不能再引入遗漏的图资源读写。

## 用同一个场景检验三种候选

游戏主相机和小地图共享部分场景与阴影。编辑器同时打开 Game 与 Scene，二者尺寸、相机和输出纹理不同。Game 要与独立运行时一致，Scene 复用场景绘制后消费颜色及深度来画 Gizmo 和轮廓。egui 最终显示多个视图。关闭 Scene 时不再录制它的专属任务。

| 候选 | 先画出怎样的调用路径 | 需要确认 |
| --- | --- | --- |
| A　可直接调用的 Trait | 调度方准备输入，调用整帧或单视图方法，返回图资源 | 多视图共享工作归谁，如何避免 Context 重新包含整个 World |
| B　单个 System | System 获取资源，显式调用普通 Rust 函数组装多个视图 | Scene 能否复用函数而无需重复运行整个 System，参数与可变借用如何控制 |
| C　Plugin 组织多个 System | 安装准备系统、录制系统和汇总步骤，复用公共绘制函数 | 哪些顺序由 Schedule 表达，如何避免每个 System 都独占同一张图，是否需要新插件接口 |

比较时将注册、CPU 调度和普通函数复用分别考虑。即使选 C，也可以把视图绘制写成可直接调用的函数。只有具体调用方需要可替换行为时，再评估 Trait 的价值。

**本轮应得到的结果**　给出一条完整调用链，列出场景级、视图级、Pass 级输入输出。说明共享阴影由谁录制一次、谁传递版本化句柄、谁最后拥有并消费图。再加一个需要深度和法线的 SSAO 功能，写明缺少法线时谁选择显式录制预处理或关闭效果。避免把 GPU 依赖重复写进 ECS 排序。

## 回到当前源码

1. [graphics::install](../../kairos_graphics/src/lib.rs#L78) 通过 `Schedules` 注册 Extract 系统。[Scene 与 Game 提取](../../kairos_graphics/src/extract.rs#L43) 分别写各自的 View 数据。先对照现有安装方式再评价 Plugin，历史伪代码中的 `app.add_plugins` 只是候选写法。
2. [GameViewHost](../../kairos_editor_app/src/game_view.rs#L78) 目前自行创建附件、选 VP、遍历 draw 并登记 egui 纹理。[新宿主](../../kairos_editor_app/src/host.rs#L468) 收集 Game 与 egui 命令。[SceneWindow](../../kairos_editor/src/ui/scene_window.rs#L363)、[材质预览](../../kairos_editor/src/ui/inspector/material.rs#L1280) 属于另一套编辑器路径，作为需求样例，不能假定它们已经接入新宿主。
3. [redraw](../../kairos_engine/src/runtime.rs#L294) 在取得 Surface 后调用宿主录制、建图和呈现。[现有 RenderPipeline](../../kairos_graphics/src/render_pipeline.rs#L172) 仍拥有设备、窗口、egui 与缓存。[Pass 执行](../../kairos_graphics/src/render_pipeline.rs#L583) 仍访问 World。讨论时分清现有执行器和拟设计的管线组织接口。

## 后续议题顺序

1. **图与 ECS 的交接。** 明确 Extract、Prepare、录制、图编译、Draw Preparation、编码的先后及可并行工作。用 SSAO 与跨 Command 的 ShadowMap 验证扩展方式。讨论帧身份验证、导入导出、历史资源和副作用。
2. **Camera 到 DrawCall。** 设计可见性、LOD、队列、排序和实例数据。验证不透明物体关闭排序、透明 A1 → B1 → A2 保序、同一网格参与阴影与颜色绘制。
3. **Shader、Material 和 GPU Pipeline。** 确定变体、布局、绑定、缓存键与失效。现有 [PipelineKey](../../kairos_graphics/src/render_pipeline.rs#L52) 已含纹理绑定类型，还要对照[实际创建参数](../../kairos_graphics/src/render_pipeline.rs#L1109)核实目标格式、深度与采样条件。
4. **跨帧执行。** 倾向主 World 移交数据给独立执行环境。第二个 ECS World、正式单线程模式、在途帧上限和背压均未定。明确 Window、Surface、egui、Resize、设备丢失与退出的所有权。
5. **编辑器、运行时刷新和迁移。** 对照[资产侧的现有保证](../plan/asset-system-extension/README.md)及 [M3 刷新要求](./m3-render-pipeline-conversation.md)。验证 Play 前等待、Play 中连续 Apply、失败保留旧版、关掉 Game 仍能完成刷新。给出分阶段迁移、回退条件与 CPU/GPU 实测方案。
