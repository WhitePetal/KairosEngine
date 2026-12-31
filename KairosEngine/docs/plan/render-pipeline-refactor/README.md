# 渲染管线重构开工规划

2026-12-31 · 复核基线 `b0ff4913` · [完整讨论和决策](../../ai/render-pipeline-refactor-conversation.md) · [后续议题](../../ai/render-pipeline-refactor-next.md)

**G0～G3 已完成。** [旧图基线](g0-baseline.md)记录了实际风险。[新图](../../../kairos_graphics/src/graphics_graph/recording.rs)在 CPU 上完成录制、验证、裁剪、拓扑调度和临时纹理分配规划。编译结果可查看每个存活版本的使用区间、物理绑定和整帧临时纹理的估算用量。现有引擎和编辑器继续走旧路径。旧讨论中的 M0～M6 和 M3.1 等候选编号不沿用。

| 范围 | 状态 | 交付边界 |
| --- | --- | --- |
| G0 现状与风险样例 | 已完成 | 固定可观察的行为与失败场景，记录旧路径基线 |
| G1 图构建、资源版本和 B2 指令录制 | 已完成 | 一张图、多个一次性 Command，先打通最小纹理读写和显式 Copy |
| G2 依赖、验证、裁剪与调度 | 已完成 | 生成可检查的 CompiledGraph，先验证正确性 |
| G3 物理资源规划 | 已完成 | 统一纹理格式，验证单队列、同规格临时纹理复用和导出保护。设备资源池与在途回收另议 |
| G4 执行与迁移 | 等待接口决策 | 先定 ECS、绘制准备、宿主输出和资源所有权，再接 wgpu 与编辑器 |

## 起点与边界

- [当前 redraw](../../../kairos_engine/src/runtime.rs#L294) 收集宿主的 Command，调用 `GraphicsGraph::build`，随后由旧 `RenderPipeline::present` 编码和呈现。首批在 `kairos_graphics` 内验证新图核心，保留可运行的旧路径。复用现有模块，避免一次替换引擎主循环、编辑器和资源系统。
- [AssetSystem 第一轮](../asset-system-extension/README.md) 已提供 TexturePixels、GpuTexture 和按资产版本发布的机制。[当前绘制](../../../kairos_graphics/src/render_pipeline.rs#L646) 已读取 `AssetViews<GpuTexture>`，仍在执行时查询 World。图内写入版本与资产 revision 各自独立。无需重新实现纹理上传或资产驻留。
- [Inspector 计划](../inspector/implementation.md) 保留原有编号和验收范围。运行时 Apply 依旧要求旧版可用、安全帧边界切换、关闭 Game 后可完成刷新。首批离线图验证不覆盖该链路。

## G0　记录基线并选择失败样例

- [x] 对照[命令录制](../../../kairos_graphics/src/graphics_graph/graphics_command.rs#L64)、[建图](../../../kairos_graphics/src/graphics_graph/graph.rs#L29)与[执行](../../../kairos_graphics/src/render_pipeline.rs#L506)，记录 Game、egui 的实际输入与输出。当前各 Command 先局部连边再汇总。核对跨 Command 的纹理消费、不同附件编号及输出映射。
- [x] 用 `A → {B, C} → D` 检查共享前驱。现路径对反图 DFS 的发现顺序倒序执行，不能据此保证所有边都满足先后约束。保留能区分拓扑顺序正确与否的样例，不固定无关兄弟节点的次序。
- [x] 检查[合并条件](../../../kairos_graphics/src/graphics_graph/graph.rs#L216)和[实例分组](../../../kairos_graphics/src/graphics_graph/graph.rs#L296)。记录不同 VP、附件 Load/Store、存在其他消费者、透明物体 A1 → B1 → A2 四类风险。

**退出条件**　列出每个样例预期的可观察结果和旧路径实际情况。旧接口无法表达的情形直接用作新图验收输入。无需长期保留验证旧缺陷的测试。

[实测记录与复现步骤](g0-baseline.md)涵盖两个宿主的纹理交接、附件编号、共享前驱、合并和实例顺序。旧图的菱形遍历得到 `B → A → C → D`，违反 `A → B`。后续只检查边约束及每个节点执行一次。

## G1　构建入口与指令录制

- [x] 由 GraphicsGraph 创建多个可独立录制的 GraphicsCommand，整帧共享资源身份。创建 Command 不长期独占图。提交消耗 Command，编译消耗图。防止跨图混用和引用未提交的生产者。
- [x] 先以颜色附件和纹理采样贯穿版本链。读取借用，更新消耗旧句柄并返回新句柄。区分未初始化、导入已有内容、Load 保留和 Clear 覆盖。写入后返回的资源可供其他 Command 引用。底层 ID 布局不预设。
- [x] 声明阶段取得 Pass 内访问凭证，随后同步录制抽象指令。图保存自持有的访问记录与指令数据，延后编码。先验证一种采样绘制和显式 Copy。把 Buffer、深度、Compute、子资源访问按实际用例追加，不提前冻结完整指令枚举。
- [x] 复核 Rust 编译期约束。未声明的裸纹理不能直接采样，访问凭证不能跨 Pass，重复写入旧句柄和重复提交无法通过编译。在接口上保证这些约束，不用运行时布尔状态重复维护。

**退出条件**　能独立录制 Shadow、Main、UI，主场景读取阴影，UI 继续更新主颜色并导出。逆序提交仍能识别正确的生产者。此时仅检查录制结果，无需设备、World 或实际绘制算法。

### G1 实现与边界

- [录制入口](../../../kairos_graphics/src/graphics_graph/recording.rs)为 `kairos_graphics::graphics_graph::recording::GraphicsGraph::scope`。图作用域区分不同帧的可写句柄和命令。创建命令时预留槽位，写入时以命令和 Pass 的位置标识新版本。导出、提交和编译分别消耗纹理句柄、命令和图。离开作用域后，记录中的纹理编号仍能区分结构相同的两张图。
- [录制一个 Pass](../../../kairos_graphics/src/graphics_graph/recording/pass.rs) 时先用 `sample` 借用输入，再用 `color_attachment` 消耗目标并结束声明。首版单颜色附件固定 Store，Load 读取旧内容，Clear 携带线性 `kairos_color::Color`。两种写入都保留前一版本的身份。只有本 Pass 的凭证可以传给 `draw_sampled`。整张纹理复制由 `copy_texture` 显式录制。
- [提交完整性检查](../../../kairos_graphics/src/graphics_graph/recording/validation.rs)在结束录制时核对采样输入、复制源和导出版本，也检查颜色附件和复制目标的上一版本。漏交被引用的生产者返回 `MissingProducer`。允许丢弃未被引用的命令。Clear 只保留版本关系，G2 仍可裁剪无其他用途的上一次写入。
- [验收样例](../../../kairos_graphics/src/graphics_graph/recording/test.rs)从 UI 导出回查 Main、Shadow，还覆盖显式 Copy、两次读取后覆盖、遗漏提交和跨图查询。只需要检查原始命令时使用 `finish(self)` 取得 `RecordedGraph`，命令枚举顺序不代表执行顺序。

## G2　编译与验收

- [x] 建立版本生产者、消费者和内容依赖。以 Present、导出和明确的外部副作用作为保留起点。图的叶节点可能没有任何可观察用途。
- [x] 对存活任务补齐共享存储上的先读后写、先写后写及显式顺序约束，执行拓扑排序。验证访问冲突、未初始化读取、缺失生产者和环。错误应指向相关 Pass、资源版本与访问方式。
- [x] 输出可检查的任务序列和资源使用区间。遇到无法调度的旧内容读取，要求调用者显式复制或更换目标。禁止编译器静默插入额外 GPU 工作。第一批可以不合并 Pass，等有等价性验证后再开放优化。

| 场景 | 验收结果 |
| --- | --- |
| Shadow、Reflection → Main → UI，打乱提交顺序 | 两个输入均先于 Main，UI 最后，互不依赖的输入无需固定先后 |
| 菱形共享前驱 | 每个存活节点执行一次，所有生产者都在消费者之前 |
| A 完全写入，B Clear 覆盖，只有 B 导出 | 无副作用的 A 可裁剪。将 Clear 改为 Load 后保留 A |
| 两个读者都读 v1，随后原位写 v2 | 两次读取都先于覆盖。若显式约束造成环，返回诊断 |
| 水面同时采样并写同一子资源 | 报访问冲突。调用者显式 Copy 到不同纹理后可编译，计划内只有声明的复制 |
| 无输出支路与有副作用支路 | 前者移除，后者保留。不能因副作用没有纹理消费者就丢弃 |

**退出条件**　通过上述样例，输出只包含用户录制并保留的任务。无窗口、无 GPU 即可验证。此处的通过仅代表图核心可用。

### G2 实现与边界

[编译入口](../../../kairos_graphics/src/graphics_graph/recording/compile.rs)为 `GraphicsGraph::compile(self)`，也可以在检查录制后调用 `RecordedGraph::compile(self)`。两条路径都返回 `Result<CompiledGraph, RecordingError>`。

1. **检查声明。** [结束录制](../../../kairos_graphics/src/graphics_graph/recording/validation.rs)时检查全部已提交的声明和图引用。缺失生产者、未初始化读取、同一颜色目标被采样和写入分别返回 `MissingProducer`、`UninitializedRead` 和 `AccessConflict`。当前按整张纹理判断冲突。附件 Load 可以读取自身旧内容。
2. **保留任务。** `present`、`export` 消耗最终纹理句柄。`GraphTexture::producer()` 可在句柄移交前取得 Pass 引用，供 `mark_side_effect` 和 `order_before` 使用。编译器从宿主输出和标记了外部副作用的 Pass 反向追踪 `RecordedPass::reads()`，包含声明的采样、Load 和 Copy 源。仅指定顺序不会保留任务。
3. **确定顺序。** 对存活任务按版本连接生产者和读者，并找到同一纹理的下一次存活写入。即使中间有被裁掉的写入，仍须让前一次写入和所有旧内容读者先完成。两个端点都存活才应用显式先后约束。拓扑排序失败时，`Cycle` 列出环内的显式约束和纹理访问双方。调用者可调整顺序、显式复制或改用其他目标。编译器不补录 Copy，不合并 Pass。
4. **检查计划。** `tasks()` 只含存活任务。按 `interval(version)` 查看从首次到末次使用的闭区间，任务下标从 0 开始。`tasks().len()` 表示最后一次任务之后向宿主交接的时点，适用于 Present 和导出。直接交接已导入纹理可得到零任务计划。Clear 或 Copy 目标的 `previous` 仍记录原始写入链，已裁掉的版本没有使用区间，也查不到执行计划中的生产者。

[调度测试](../../../kairos_graphics/src/graphics_graph/recording/compile_test.rs)与[录制及菱形测试](../../../kairos_graphics/src/graphics_graph/recording/test.rs)覆盖上表六组场景。测试只约束存在依赖的先后关系。

## G3　临时资源规划

[规划器](../../../kairos_graphics/src/graphics_graph/recording/allocation.rs)只消费 G2 的单队列顺序和版本闭区间。它不改动调度，也不会为保留旧内容插入复制。所有物理编号仅在当前计划内有效。

- [x] Opaque → Skybox → Transparent 通过 Load 原位更新同一张颜色附件。
- [x] 五个同规格全屏结果交替采样与写入。没有其他消费者时，含最终导出只需两张临时纹理。
- [x] 普通复用排除同一任务的输入和输出、其他重叠区间、尺寸或格式不同的纹理，以及尚未交接的输出。分别统计计划分配量和同时活跃的峰值。

### G3 资源声明和绑定

1. **管线决定规格。** [TextureDesc](../../../kairos_graphics/src/graphics_graph/recording/texture.rs) 接受具体的非零二维尺寸和颜色格式，当前固定单层、单 mip、单采样。用 `graph.texture_desc(&source)` 取值后可调用 `half_resolution()` 和 `with_format(...)`。奇数边长向上取整，派生不引入图依赖。HDR 预设和画质策略由管线决定。整张 Copy 要求规格相同。
2. **图推导用途。** 根据存活任务声明的采样、颜色附件、Copy 源和目标合并用途。压缩格式等不可用于颜色附件。导入时由宿主给出已有能力，图只能在其范围内使用。通过 `export_for` 补充宿主用途，例如交给 UI 采样。`export` 和 `present` 本身只声明交接。设备可选特性由执行层检查。
3. **按内容连续性复用。** Load 的前一个版本必须在本任务结束使用，且由同一张物理纹理继续承载。Clear 和整张 Copy 的目标可以换绑。只从同规格的空闲纹理中选择，任务结束才释放，保证普通复用满足 `last < first`。来自外部的纹理在裁剪、覆盖后仍绑定原存储。
4. **允许导出前复用。** 输出可以使用之前已空闲的纹理，自产生起一直保留到宿主交接。图不推定交接即 GPU 完成。历史资源、在途回收、跨帧持有和多队列同步留待后续。
5. **检查计划。** [CompiledGraph](../../../kairos_graphics/src/graphics_graph/recording/compile.rs) 的 `binding(version)` 区分外部导入与图内物理编号。可用 `physical_texture(id)` 查规格和用途，用 `physical_textures()` 列出全部临时对象。`memory()` 分别报告总分配字节、峰值活跃张数和峰值活跃字节。按格式块大小估算，排除外部纹理、驱动对齐和分配器开销。

### G3 格式迁移

[统一格式表](../../../kairos_graphics/src/texture/format/catalog.rs)声明 101 种颜色格式和 6 种深度或模板格式，并生成双向 wgpu 映射。公开的 `TextureFormat` 取代旧 `AttachmentFormat`。资产设置、编解码、Inspector 和基准测试使用同表生成的 `ColorFormat` 子集，保留原有序列化名称和顺序。深度格式不能传给颜色编解码。glTF 解码后的通道布局另称 `ImagePixelLayout`，不改变序列化数据。

旧执行器继续负责绘制，检查附件用途和设备支持，管线缓存键包含实际颜色、深度格式。`get_frame_buffer_format()` 对格式表之外的原生格式返回 `None`。新图尚未录制深度附件或接入设备执行。

[分配验收](../../../kairos_graphics/src/graphics_graph/recording/allocation_test.rs)使用以下固定输入。表中只计图内临时纹理。

| 场景 | 物理纹理总数 | 峰值活跃张数 | 总分配字节 | 峰值活跃字节 |
| --- | ---: | ---: | ---: | ---: |
| 三次连续绘制，64 × 32，RGBA16F | 1 | 1 | 16,384 | 16,384 |
| 五级后处理，1920 × 1080，RGBA16F，A → B → A → B → A | 2 | 2 | 33,177,600 | 33,177,600 |
| 保留一次快照，同时从原图复制最终结果，8 × 8，RGBA8 | 3 | 3 | 768 | 768 |
| 三个不重叠、各 256 字节、规格不同的结果 | 3 | 1 | 768 | 256 |

## G4 前需要的决定

1. [RenderPipeline 与 ECS](../../ai/render-pipeline-refactor-next.md) 如何让 Game、Scene 复用场景绘制，谁持有图、收集各 Command 和触发编译。
2. 确定 RenderQueue、材质绑定及 GPU Pipeline 特化的输入。排序可关，保持顺序与允许重排分别处理。高层指令在建图前交代全部图资源访问，Draw Preparation 不得补录新依赖。
3. 明确持久纹理、历史资源、egui 与 Surface 的导入导出、回收和跨帧所有权。再规划旧执行器迁移、图合并验证、视觉与性能基线、失败回退。

暂缓整条 Forward/Deferred 管线、资产化、GraphicsBundle、独立渲染线程和可视化编辑器。SSAO 用于检验抽象，不列入第一批效果交付。

## 实施后的验证与记录

在 Rust 工作区运行 `cargo test-crate kairos_graphics`。改动被其他 crate 依赖的接口或实现时加跑 `cargo check --workspace --all-targets`。迁移宿主时按实际改动补对应 crate 的测试。记录基线提交、变更范围、实际命令、结果及未覆盖的平台。接入设备后再做 Game、Scene、预览、egui 和地板纹理 Apply 的集成验证。

### G0、G1 验证记录

起点 `f283262d`，macOS Apple Silicon，Rust 1.97.1。改动限于 `kairos_graphics` 的录制模块、复用 `kairos_color` 的依赖与锁文件，以及本目录的文档。

| 命令 | 结果 |
| --- | --- |
| `cargo test-crate kairos_graphics` | 基线 93 通过，实施后 99 通过，均有 3 个依赖 wgpu 适配器的既有用例默认忽略 |
| `cargo test -p kairos_graphics --doc graphics_graph::recording` | 1 个完整示例及 7 个编译失败示例通过。另用 rustc 对照验证了各反例的错误原因和修正写法 |
| `cargo check --workspace --all-targets` | 通过 |
| `cargo clippy -p kairos_graphics --all-targets --no-deps` | 完成，旧代码仍有警告，新增模块无警告 |
| `rustfmt --check --edition 2024 kairos_graphics/src/graphics_graph.rs` | 通过 |

未覆盖其他平台、真实窗口、GPU 执行和编辑器集成。G0 的旧路径实测范围见[基线](g0-baseline.md)。

### G2 验证记录

在 `f283262d` 工作区的 G0、G1 实现上继续，macOS Apple Silicon，Rust 1.97.1。G2 改动集中在 `kairos_graphics/src/graphics_graph/recording.rs`、同名子目录和本计划。

| 命令 | 结果 |
| --- | --- |
| `cargo test-crate kairos_graphics` | 108 通过，其中图录制与编译 15 个。3 个依赖 wgpu 适配器的既有用例默认忽略 |
| `cargo test -p kairos_graphics --doc graphics_graph::recording` | 1 个完整示例与 8 个编译失败示例通过。用 rustc 逐例确认预期错误和修正后的合法调用，包括禁止跨图引用 Pass |
| `cargo check --workspace --all-targets` | 通过 |
| `cargo clippy -p kairos_graphics --all-targets --no-deps` | 完成，既有代码仍有警告，图录制与编译模块无警告 |
| `rustfmt --check --edition 2024 kairos_graphics/src/graphics_graph.rs` | 通过 |

另用临时 CPU 程序交叉遍历四条命令的 24 种创建顺序和 24 种提交顺序，576 组均满足依赖和使用区间要求。对同一导入纹理连续写入 10,000 次，仅 Present 最终版本。全部 Clear 时只保留最后一次写入，全部 Load 时保留 10,000 次写入。

未验证其他平台、GPU 编码、物理纹理分配或编辑器呈现。新图未接入运行时。

### G3 验证记录

在 `f283262d` 工作区的 G0～G2 实现上继续，macOS Apple Silicon，Rust 1.97.1。改动覆盖 `kairos_graphics` 的格式表、资产颜色格式、附件、旧执行器格式检查与缓存键、新图录制及规划，另迁移两个编辑器和 `kairos_engine` 的纹理基准测试。图形库使用工作区已有的 bitflags 版本。

| 命令 | 结果 |
| --- | --- |
| `cargo test-crate kairos_graphics` | 实施前 108 通过，实施后 118 通过，其中新图 23 项。另有 3 项默认忽略 |
| `cargo test-crate kairos_graphics headless_ -- --ignored` | 3 项无窗口 wgpu 资产纹理测试全部通过 |
| `cargo test -p kairos_graphics --doc graphics_graph::recording` | 1 个完整示例及 8 个编译失败示例通过。另用 rustc 逐例核实了实际错误 |
| `cargo test-crate kairos_engine` | 38 通过 |
| `cargo test-crate kairos_editor` | 78 通过 |
| `cargo test -p kairos_editor_app --bins` | 两个二进制目标合计 354 通过，7 项默认忽略 |
| `cargo check --workspace --all-targets` | 通过，含纹理编解码基准 |
| `cargo clippy -p kairos_graphics --all-targets --no-deps` | 完成，既有代码仍有警告。图录制、分配和格式表模块无警告 |
| `rustfmt --check --edition 2024 --config skip_children=true` | 本轮涉及的 Rust 文件通过 |

另用临时 CPU 程序生成 2,048 张混合读写图，共 49,402 个存活任务。按任务时点独立核对闭区间、采样与写入分离、Load 原位绑定、用途并集、各规格物理数量与内存峰值。初次清空 1 × 1 RGBA8 后连续执行 10,000 次 Load，保留 10,001 个任务，共用一张纹理，估算峰值 4 字节。

无窗口设备测试只验证现有资产上传、恢复与回收。未验证其他平台、真实窗口、旧执行器的视觉输出或新图的 GPU 分配和编码。新图的字节统计不能作为实测显存数据。
