---
Status: accepted
---

# 单一 `.meta` 与运行时产物边界

> 2026-12-21 与用户确认。修正 [ADR 0021](./0021-project-asset-records-and-references.md)
> 的物理布局：项目记录与 loader/processor 动作回到同一个 `<file>.meta`，不再另立
> `.assetmeta`。ADR 0021 的身份、类型、引用和完整性模型保持不变。

## 背景

把项目记录拆成 `.assetmeta` 后，每个资源要管理两个伴生文件；而对用户和工具来说，
`.meta` 本来就是最自然的名字。loader action 和项目身份虽有不同生命周期，但可以放在同一个
容器里、作为两个明确的字段，而不必靠两个文件区分。另一个约束来自运行时：目前直接
加载 `.png`/`.mesh` 的源格式适合开发期，但发行版应当加载压缩纹理、烘焙网格等派生
表示，不能让游戏代码、组件引用和资产身份绑死在这些源格式上。

## 决策

1. **每文件一份 `<file>.meta`。** `AssetMeta` 的字段是
   `meta_format_version`、可选的 `processed_info`（旧加工缓存）、
   `project: Option<ProjectRecord>` 和 `asset: AssetAction`。
   - `project` 是项目身份层：`asset` identity（GUID + `AssetTypeId`）和/或
     `import_record`，另有记录 schema 版本。
   - `asset` 是加载/加工动作：`Load { loader, settings }`、`Process { ... }` 或 `Ignore`。
   - `project` 必须可选：`Library/` 的旧加工件只有 loader action，不属于项目资产。
     项目目录只读取带 `project` 的 `.meta`；`AssetCatalog` 通过 `AssetMetaMinimal`
     同时得到 loader 动作与未知 settings 类型的项目记录。
   - `.assetmeta` 已从磁盘与代码中移除；`AssetMetaMinimal` 也带 `project`，读取同一份
     文件，不另建清单。
2. **值保持纯净，配置留在 `.meta`。** 纹理/网格的字节或值文件不再被塞入引擎配置。
   第三方格式无需理解 Kairos 的 loader 设置；配置可以改 loader、改 settings、
   换烘焙器而不改内容。
3. **资源语义的加载器名。** 规范 `.mesh` 的加载器叫 `MeshLoader`；旧的 `mesh_bin`
   加工产物加载器降为兼容层 `ProcessedMeshLoader`。`MeshDocumentLoader` 这个把资源
   叫成文档的名字不再存在。
4. **运行时地址是解析结果，不是资产身份。** 公开调用始终是
   `AssetRef<A>` → `ProjectAssetResolver` → `Handle<A>`。
   `ProjectAssetResolver` 的契约只承诺返回“当前可加载地址”，不承诺它是源文件；
   今天的 `ProjectAssets` 返回规范 `.png`/`.mesh` 路径，将来的 cooker 可以返回
   `Library/` 下按 `(AssetGuid, 内容指纹, 设置, 平台)` 生成的压缩产物，调用方不变。
   派生路径是缓存，不是资产记录；不写入 `AssetRef`，不带 GUID，不作为第二个资产。
   生成产物旁边的加载元数据若需要，是构建清单，不回写项目 `.meta`。
   - 消费者继续只认 `AssetTypeId`/Rust 加载类型和 `Handle<T>`，不检查源后缀。
   - 今天不做压缩实现；保留的缝是 resolver、稳定类型和 view/loader 分层。将来若要
     多质量/多平台 view，在该 resolver 的请求上加入 view 参数，不改 `AssetRef`。
5. **旧路径链不复活。** 运行时当前入口都已走 `AssetRef`。`.audio` 文档也通过
   `AssetRef` 指向原始音频 `audio_source` 资产，不再存 `source_path`；loader 以即时
   loader dependency 读取源字节。项目 `.glb.meta` 和新导入改为 `Ignore`，不再写
   `Process`；旧 `Process`/`TextureLoader`/`MeshProcessor` 与 `Library` 读路径只留下
   显式 opt-in 的兼容测试和旧编辑器代码，不是新资源入口。

## 后果

- 现有 57 份 `.meta` 已合并：53 份带 `project.asset`（含 9 个 `audio_source`），
  4 个 `.glb` 只有源导入账本；`.meta` 同时带正确的 Load action（`.glb` 是 Ignore）。
  每个项目资产仍只有一个 GUID。
- `AssetCatalog` 只扫描 `.meta`；没有 `project` 的文件被忽略，不能成为资产。重复 GUID、
  类型不一致、缺文件等校验不变。
- 未来的压缩产物只改变 resolver 返回的地址与 loader 的选择；`AssetRef`、组件文档、
  目录和工具不必改格式。

## 关联

- [ADR 0021](./0021-project-asset-records-and-references.md) — 身份、引用与完整性。
- [ADR 0020](./0020-source-file-assets.md) — 源文件与子资产。
- [ADR 0002](./0002-asset-meta-sidecar-ron.md) — `.meta` 的 RON 容器。
