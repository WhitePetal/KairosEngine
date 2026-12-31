# G0 旧渲染图基线

对应 [G0 验收](README.md)。实施起点 `f283262d`，从规划基线 `b0ff4913` 到该提交，下面核对的图、执行器和宿主代码没有变化。

## 一帧实际传递了什么

以下是源码核对。以维护中的 `kairos_editor_app` 为准。

1. [redraw](../../../kairos_engine/src/runtime.rs#L294) 更新引擎、取得 Surface，再收集宿主的命令。[宿主](../../../kairos_editor_app/src/host.rs#L453) 已在提交 Game 前完成本帧 egui 的网格化。提交列表是可选的 Game，再到 egui。
2. [Game](../../../kairos_editor_app/src/game_view.rs#L78) 读取 `GameView` 的尺寸、背景色、绘制列表及相机实体的 `CameraView` 矩阵。尺寸不可渲染时不建命令，没有有效矩阵时仅清屏。颜色 RGBA8 和深度模板 D24S8 各自从局部 0 开始，均为 LoadClear / Store。绘制记录 Mesh 和 Material 句柄及变换，执行时才从 World 找到材质、着色器和 `AssetViews<GpuTexture>`。没有待接收的请求时，Game 追加 Bind，将颜色视图注册给 egui，通过 oneshot 交回句柄。
3. [面板绘制前](../../../kairos_editor_app/src/app.rs#L1428) 取出上次呈现时注册的纹理 ID，尚无结果时没有新图可画。**本帧 egui 并不采样本帧刚录制的 Game 附件**。旧版 `kairos_editor` 也经[异步句柄](../../../kairos_editor/src/ui/game_window.rs#L179)传图，Game 清屏色沿用附件默认值。
4. [egui 命令](../../../kairos_editor_app/src/host.rs#L226) 输入裁剪图元、屏幕参数、待更新纹理，使用单位 VP，无深度，直接向内部 FrameBufferColorAttachment 做 LoadClear / Store。[执行器](../../../kairos_graphics/src/render_pipeline.rs#L318) 将该附件绑定到当前 Surface 视图。Output 节点只交出待释放的纹理 ID，提交后呈现 Surface，再释放这些 ID。Output 本身不负责复制颜色。

## CPU 复现

在 Rust 工作区用临时示例运行 `cargo run -p kairos_graphics --example g0_observe`。通过旧 [GraphicsCommand](../../../kairos_graphics/src/graphics_graph/graphics_command.rs) 录制，在 [GraphicsGraph::build](../../../kairos_graphics/src/graphics_graph/graph.rs#L29) 后检查公开节点、边和实例组，按 [present 的遍历](../../../kairos_graphics/src/render_pipeline.rs#L464) 收集反图 DFS 的 Discover 事件并逆序弹出。以下为实际建图和遍历结果，未运行窗口、GPU 编码或像素对照。临时探针已移除，复现输入保留在下表。

| 输入 | 预期可观察结果 | 旧路径实测 |
| --- | --- | --- |
| 按宿主顺序提交 Game、egui，各自的颜色编号均为 0 | 两套局部资源独立，引用和写入指向同一全局附件 | 仅有 Game → Bind、egui → Output 两条边。Game 和 Bind 为 0，egui 的颜色和 VP 为 1，**Output 仍为 0**。遍历为 egui、Output、Game、Bind。编号错误未改变直接写入 Surface 的目标 |
| 第一条命令占一个颜色槽，第二条命令向局部 1 写入并 Bind | 第二条的写入和绑定都指向全局 2 | 两者均为 2。前一条命令没有输出的孤立 Pass 也保留了 |
| 两个 Pass 分别写 x、y，共用深度 0，前者清深度、后者 Load | 后者读取前者存下的深度 | 零条边，遍历为 y、x。建图仅跟踪各 Command 内颜色附件的最近写者 |
| 菱形，见下方复现步骤 | 每个节点只出现一次，四条生产关系全部满足 | 建图有全部四条边，遍历为 **B、A、C、D**，违反 A → B |
| A 清颜色并 Store，B 在同一目标上 Load / Store，两次绘制的 VP 分别为单位矩阵和不同的平移矩阵 | 各绘制使用各自 VP | 合并为 A，两次绘制同属 VP 0，B 的 VP 1 不再被引用 |
| A 和 B 写同一目标，改变 Load / Store | 保留首次加载、末次存储以及中间清除语义 | A 为 LoadClear / Store 时，B 的 LoadClear 阻止合并，Load / Discard 却被合并且末次仍为 Store。A 为 LoadClear / Discard、B 为 DontCare / Store 时合并后仍为 Discard |
| A → Bind(x)，再录制 B Load(x) → Output(x) | 观察 A 的分支必须能区分 A 与更新后的 B，无法保留时应诊断 | 合并后 Bind 和 Output 都连到含两次绘制的 A，原来的观察点丢失。Bind 注册视图，不保存像素快照 |
| 同一 Mesh、两种 AlphaBlend 材质，按 A1、B1、A2 录制，变换 x 分别为 1、2、3 | 要求保序时实例展开仍为 1、2、3 | [实例分组](../../../kairos_graphics/src/graphics_graph/graph.rs#L296)得到 `[[1, 3], [2]]`，A2 越过 B1 |

### 菱形的判定方法

在同一命令中让 A 清除并存储 x、y，B 加载并存储 x，C 加载并存储 y，D 加载并存储 x、y，最后输出 x。只为 B 增加一个独立的深度附件，防止旧合并器吞掉 A → B。按执行位置检查 `A < B`、`A < C`、`B < D`、`C < D`，再核对每个节点只执行一次。B、C 之间没有顺序要求。

### 旧接口无法表达的输入

旧命令没有跨命令的图纹理采样声明，复用局部编号也不会产生这种关系。旧 `CopyAttachmentToEGui` 在建图处仍是 `todo!`，不能作为通用纹理复制。新图用 Shadow → Main → UI 的逆序提交检查版本来源，用显式 Copy 分离旧内容与后续写入。调度、保留和冲突判定留给 G2。
