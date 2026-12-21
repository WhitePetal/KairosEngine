---
Status: accepted
---

# 项目资产用独立记录承载身份，用引用而不是路径连接

> 2026-12-21 后续（[ADR 0022](./0022-single-meta-and-runtime-artifacts.md)）：项目记录与
> loader 配置重新合回同一个 `<file>.meta`；`.assetmeta` 不再存在。本文的身份、类型、
> 引用、解析和完整性模型保持有效。

> 2026-12-21 与用户确认后落地。补充并修改 ADR 0020 的物理记录方式：资产身份、
> 稳定类型和导入账本不再放进 loader 的 `.meta`，而是文件自己的
> `<file>.assetmeta` 项目记录。ADR 0020 的「源文件 → 独立资产」「三向同步」「语义指纹」
> 等模型不变。

## 背景

ADR 0020 把 `.mesh` 物化成有 GUID 的独立资产，但身份只在这条 Mesh 导入分支里存在：

- `AssetMeta` 同时装 loader/processor 设置、加工缓存、可选的 GUID 和可选的导入记录；
  字段各自可选，非法状态也能写入；同一个 `.mat` 还能被加载成两种运行时类型，单一的
  loader action 不适合承载身份。
- 生成物位于 `Library/`，又带自己的 `.meta`，看起来像第三个资产；运行时仍读
  `Library/.../Ball.glb` 这类路径，材质和音频里的依赖也都是绝对工作区路径。
- `AssetKind`（导入器词汇）、文件类型表（后缀/ UI）和 Rust `Asset` 类型是三套答案。
  文件后缀不能决定身份，`std::any::type_name` 也不适合做持久标识。
- 目录、导入、匹配和索引代码只在 `kairos_editor_app` 私有模块里；运行时无法用它，
  重复 GUID 也只在 TODO 里。

## 决策

1. **项目记录与加载元数据分开。** 每个文件可以有 `<file>.assetmeta`：
   `ProjectRecord { format_version, asset: Option<AssetIdentity>, import_record: Option<ImportRecord> }`。
   `AssetIdentity { guid, asset_type }`。`AssetMeta` 继续只描述 loader/processor 与加工缓存。
   一个只会是源的 `.glb` 只有 `import_record`，没有 asset identity；`Library/` 下的成品
   没有 `.assetmeta`，因而永远不是项目资产。PNG 这类自身就是资产的文件两者都可以有。
2. **一个资产一个 GUID、一个稳定类型，可以有很多运行时视图。** 持久类型是
   `AssetTypeId(String)`，不由后缀/UI/loader 类型名推导。`Texture` 是 PNG 资产的
   运行时视图；`MaterialAsset` 是材质文档，`Material` 是解析后的运行时视图；
   它们都不各自成为新资产。`SerializedMaterial`（旧路径式编辑文档）和旧原件
   `AssetMeta` 保留为过渡兼容，不再拥有项目身份。
3. **持久引用只存 GUID。** `AssetRef(AssetGuid)` 不携带路径；`AssetCatalog`
   从 `.assetmeta` 重建，解析引用得到当前文件，并校验期望的 `AssetTypeId`。
   `AssetGuid` 与运行时 `AssetId`/`Handle` 分开：一个项目资产可产生多个加载值。
   路径不会作为自动回退去猜测身份；引用丢失要明确报错，最后路径只能作为人工修复提示。
4. **索引是派生数据，完整性由共享层负责。** `kairos_asset::project::AssetCatalog`
   扫描项目记录；重复 GUID、资产文件消失、空类型和无效记录都让目录构建失败，
   不选“第一个文件”。移动/改名把资源与记录一起搬，GUID 不变；直接复制记录会
   制造重复 GUID，因此必须由显式“复制资产”操作生成新 GUID。
5. **运行时有统一的解析缝。** `AssetServer::try_load_ref::<A>(AssetRef)` 与
   `LoadContext::try_load_ref` 通过由宿主安装的 `ProjectAssetResolver` 解析；
   加载器（例如 Material 对 Shader/Texture 的依赖）使用它，不再把路径写进文档。
   `kairos_engine::project_assets::ProjectAssets` 持有目录并把同一实例装到
   `AssetServer` 上；编辑器的扫描与文件操作完成后会刷新它。
6. **规范资产可以直接加载，不必先成为 `Library` 产物。** 纹理的 `.png.meta` 从
   `Process` 改为直接 `Load`（`TextureAssetLoader`），尺寸/格式/采样设置仍在其中；
   `.mesh` 的 `MeshDocumentLoader` 从规范文档加载出运行时 `Mesh`；材质文档使用
   `AssetRef` 指向 Shader 和 Texture。旧 `Process`/`TextureLoader`/`MeshLoader`
   与 `Library/imported_assets/Default` 的旧加工流程仍存在作兼容，但它们不再是运行时
   读项目资产的必经路径。

## 考虑过的替代

- **继续扩展 `AssetMeta`、让 `asset_guid` 必填**：一个 `.mat` 有两套 loader 视图，
  加载设置还会随 representation 改变；身份不该由 loader 动作决定。单独的项目记录
  让两种生命周期都能成立。
- **`guid + 路径兜底`**：路径被删除后又出现新文件时会把旧引用悄悄接到另一个资产。
  改为 GUID 权威，只有明确的“重新关联”动作才可使用路径提示。
- **让 `AssetGuid` 直接充当运行时 `AssetId::Uuid`**：一个项目资产可以同时有
  编辑文档和运行时值（不同 store、不同 Rust 类型），运行时 id 属于视图，不能
  把项目身份压成一个加载槽。
- **恢复一份中央资产清单**：清单会成为第二权威，无法从文件和分支合并中独立
  得出真相；目录仍是可重建缓存，真相在各自记录里。

## 后果

- 当前项目记录已迁到 `.assetmeta`；`.meta` 中的旧 `asset_guid` / `import_record`
  字段已移除。所有现有 `res/` 项目资产都有唯一 GUID 和稳定类型；`.glb` 只作为源。
- 运行时按 GUID 加载材质、音频、纹理、Shader、Mesh；`Library` 的默认白纹理路径被
  删除，改走白纹理的 GUID。
- 旧 `SerializedMaterial` 路径式编辑器和旧加工管线是待退役的兼容层。文件形式变了，
  它们不能假定继续是现役编辑器或烘焙入口。
- 仍未做：文件「复制」操作的自动重新发 GUID、引用关系 UI/批量重链、已加载句柄在
  文件改名后的自动迁移（目录会刷新，加载值/句柄的重新解析另属后续）。

## 关联

- [ADR 0020](./0020-source-file-assets.md) — 源文件、子资产与三向同步。
- [ADR 0002](./0002-asset-meta-sidecar-ron.md) — `.meta` 的 loader/processor 职责。
- [kairos_asset/CONTEXT.md](../../kairos_asset/CONTEXT.md) — 术语。
