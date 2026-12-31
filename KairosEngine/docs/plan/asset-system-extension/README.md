# AssetSystem 扩展第一轮 · 纹理的运行时表示

本轮打通 [地板材质](../../../res/materials/demo_floor.mat) 引用 [地板纹理](../../../res/textures/demo_floor.png.meta) 的路径。材质持有逻辑纹理，上传与预览可以各自持有像素，绘制只读取已发布的 GPU 绑定。项目 GUID、`AssetRef` 及现有文件无需迁移。

## 接口与所有权

| 操作 | 保证 |
| --- | --- |
| `world.init_asset::<A>().init_asset_view::<V>()` | 先注册来源。每个表示有自己的 ECS 存储和维护系统，使用来源的完整 `AssetId<A>`，不另分配槽位。 |
| `views.get_handle(&source)` | 从强逻辑句柄获取 `Handle<V>`，可早于加载完成。此句柄维持来源和该表示的需求。弱 UUID 无法提升。 |
| `views.get(id)` | 短期借用上次成功发布的值，准备新版期间允许读旧版。需要与来源严格匹配时比较两边的 `revision(id)`。 |
| `views.snapshot(id)` | 获得 `Arc<AssetVersion<V>>`。即使替换或驱逐，任务和旧帧仍可读完该版。快照本身不阻止来源槽位复用。 |
| `views.begin(&sources, id)` 与 `views.publish(&sources, work, value)` | 生产者在派发前捕获版本。仅同一来源、同一内容的最新尝试可以发布。准备失败时丢弃 `work`，保留上一次发布。 |

[Handle](../../../kairos_asset/src/handle.rs) 使用 [AssetView](../../../kairos_asset/src/view.rs) 的关联类型确定来源。普通 `Asset` 自动以自己为来源。文件加载、模板和项目记录仍限定在 `Asset`。强句柄的载荷绑定目标类型。类型擦除保留目标类型，依赖访问报告来源 ID。用 `UntypedHandle::default_for_type::<V>()` 创建弱句柄，通过 `typed` 或 `try_typed` 恢复类型，所有构建都校验目标和来源。依赖就绪只表达逻辑加载完成，实际使用某个表示时还需查询相应存储。

表示存储只弱引用使用者。最后一次 Drop 与维护之间重新获取句柄，维护系统会看到新的需求。服务器按完整 ID 记录重新获取时需要跳过的 Drop。即使加载结果已被丢弃，旧 Drop 仍会被逐一抵消，存储只结算一次服务器持有的槽位。与强逻辑句柄不同，表示句柄不会向来源分配器发送回收通知。来源存在时，类型默认策略可由 `AssetView::residency` 根据单个资产覆盖。只有空闲表示适用 `ReleaseWhenUnused`。来源消失后，`Retain` 也会清理。

## 从加载到绘制

1. [AssetServer](../../../kairos_asset/src/server.rs) 在发起请求时分配 `LoadRequestId`。请求号和加载状态在同一把锁内更新。直接请求标签时，只向标签交付结果，根资产的请求和已有值保持独立。主线程过滤迟到的结果和失败。父资产接受替换时解除上版依赖的等待关系，处理完本批结果后再按当前依赖图发出就绪通知。加载失败可通过加载状态和失败事件观察，旧值仍可用。
2. `PreUpdate` 接收加载结果。[Assets](../../../kairos_asset/src/assets.rs) 的插入、覆盖和受跟踪写入产生新的 `AssetRevision`。槽位的 generation 只在复用时变化。显式 untracked 接口跳过事件和版本推进，仅供不影响表示的内部维护使用。逻辑资产先处理 Drop，随后每种表示检查需求和驻留。
3. `PostUpdate` 刷出资产事件后，各表示先按 `Removed` 撤销旧发布和在途请求，已取得的快照仍可用。随后[像素准备系统](../../../kairos_graphics/src/texture/views.rs) 接收加载器已解码的初始 mip 链。PNG 保留已接受的压缩字节与解析后的设置。再次获得像素句柄时，缺失数据由 `AsyncComputeTaskPool` 按这份输入重建。驱逐和恢复都不写盘，也不发 `Modified` 或 `Removed`。
4. 有设备时，[GPU 准备系统](../../../kairos_graphics/src/texture/gpu.rs) 为新增、修改的纹理上传，在设备接入时也补齐已加载的纹理。待上传集合使用完整的纹理 ID 表达像素需求，像素准备系统也为 `Assets<Texture>::add` 直接添加的 PNG 副本恢复数据。移除来源会取消等待。验证通过才发布，提交队列无需窗口或 Game 面板。失败时保留上一份绑定，下一次内容更新可重试。一个 World 当前使用一个设备，换设备会使旧绑定失效。
5. [绘制](../../../kairos_graphics/src/render_pipeline.rs) 从 `AssetViews<GpuTexture>` 取绑定，普通纹理与紫色回退共享绑定构造逻辑，同一份采样类型与采样器绑定类型用于创建布局和管线键。帧内持有 wgpu 绑定副本，底层释放交给 wgpu。源码变更仍通过事件驱动，避免在每次绘制时检查内容版本，延续 [ADR 0005](../../adr/0005-kairos-asset-rewrite-strategy-and-deviations.md)。

## 迁移与边界

- 运行时读像素使用 `AssetViews<TexturePixels>` 和 `levels()`，原 `Texture.data` 已移除。预览在等待像素期间保存强句柄即可，见[材质缩略图](../../../kairos_editor/src/ui/inspector/material.rs)。`Texture::from_pixels` 和 `Texture::from_image` 返回 `Result<Texture, TextureDataError>`。像素发布前会检查尺寸、层数、存储类型和逐层字节数。旧编辑器的独立草稿通过 `resident_pixels()` 读取预览。Apply 在写回前验证转换结果，失败时保留草稿。
- PNG 的 `TextureSettings.pixel_residency` 缺省时用完释放，也可在现有 Load 设置中填 `pixel_residency: Some(Retain)`。运行时创建和烘焙纹理缺少更小的恢复输入，保留原像素。地板图 1024²、RGBA8、11 层的像素共 5,592,404 字节，源 PNG 为 23,116 字节。这是数据载荷大小，未统计分配器开销或进程内存变化。
- `RenderPipeline::new` 需要可变 World 来安装设备。无窗口宿主可以直接调用 `texture::install_device`。新增表示后，多个目标类型可对应同一个 ID，少数原本仅凭 ID 推断泛型的 `add_asset` 和 `asset_value` 调用需显式标注资产类型。
- 下一阶段再评估 Mesh、按可见性安排上传、预算与延迟驱逐，以及跨设备和跨帧回收。这里验证了单设备上传、绑定复用和安全替换，未涉及完整渲染管线重构。

## 验证

在 Rust 工作区运行。默认测试无需 GPU，最后一条单独使用 wgpu 适配器，无需窗口。

```sh
cargo test-crate kairos_asset
cargo test-crate kairos_graphics
cargo test-crate kairos_engine
cargo test-crate kairos_editor
cargo check --workspace --all-targets
cargo test-crate kairos_graphics headless_ -- --ignored --nocapture
```

[表示生命周期测试](../../../kairos_asset/src/tests/install/views.rs) 覆盖重新获取、槽位复用、乱序发布和在途快照。[服务器测试](../../../kairos_asset/src/tests/server.rs) 用独立闸门控制新旧加载完成顺序。[真实材质测试](../../../kairos_graphics/src/material/test/texture_views.rs) 在隔离副本中改变磁盘内容，逐层比较恢复前后的字节，并单独验证 GPU 绑定。
