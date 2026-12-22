# 源文件 → 资产（Source file → assets）

> 2026-12-21 开工并落地。模型见 [ADR 0020](../../adr/0020-source-file-assets.md)、
> [ADR 0021](../../adr/0021-project-asset-records-and-references.md) 与
> [ADR 0022](../../adr/0022-single-meta-and-runtime-artifacts.md)。
> 最终布局是**每个文件一条 `.meta`**：其中 `project` 是项目记录，`asset` 是 loader/processor
> 动作与设置。

## 模型

- **Source file**（源文件）是磁盘上一个 importer 读取的文件（`.glb`、`.png`…），
  **Asset**（资产）是引擎里可被持久引用的对象。`.glb` 不是 Mesh，它产出 Mesh 子资产。
- **Project record**（项目记录）位于 `<file>.meta` 的 `project` 字段：
  `ProjectRecord { format_version, asset: Option<AssetIdentity>, import_record: Option<ImportRecord> }`。
  `AssetIdentity` 有**必填**的 `guid` 与 `asset_type`（稳定类型字符串，不是后缀）。
  - `.glb.meta`：只有 `import_record`，没有资产身份；`.glb` 是源。
  - `.mesh.meta` / `.png.meta` / …：有 `asset`；自身也是源的 PNG 可同时有导入账本。
  - `Library/...`：没有 `project` 字段，是派生物，不是项目资产。
- **值 / 身份分离**：规范值在 `.mesh` / `.png` / `.mat` / `.wgsl` / `.audio` 里；
  身份 / 类型 / 导入账本在 `.meta` 的 `project` 里；loader/processor 设置在同一条 `.meta`
  的 `asset` 里。值和引擎配置不混写。
- **引用**：`AssetRef(AssetGuid)` 只存 GUID。`AssetCatalog` 从 `.meta` 重建，
  解析引用取得当前路径并校验期望类型。路径不参与持久引用，也不自动回退猜身份。
  `AssetGuid` 是项目身份；`AssetId` / `Handle` 是运行时加载值的身份，二者分开。
- **一个资产、多个视图**：`SerializedMaterial` 是持久文档，`Material` 是运行时值；
  PNG 的 `Texture` 是同一个资产的运行时视图。派生值不领 GUID。

## 已落地

- `kairos_asset::project`：`ProjectRecord`、`AssetTypeId`、`AssetRef`、
  `ProjectAssetType`、`ProjectAssetResolver`、`AssetCatalog`（从 `.meta` 的 `project` 重建）。
  目录校验重复 GUID、缺资产文件、空类型、无效记录，以及导入记录的 kind 与资产
  `asset_type` 不一致；忽略 `Library/`、`target/` 与隐藏目录。
- 统一 `AssetMeta`：`project: Option<ProjectRecord>` + `asset: AssetAction` + 旧
  `processed_info`；`AssetMetaMinimal` 同样读 `project`。项目 `.meta` 和 loader 元数据
  只有一个容器，两个含义保持分开。`.assetmeta` 已全部移除。
- `AssetServer` / `LoadContext` 的 `try_load_ref` 经 `ProjectAssetResolver` 解析；
  `kairos_engine::project_assets::ProjectAssets` 持有运行目录并装入 `AssetServer`；
  编辑器扫描/文件操作后刷新它。目录刷新会对比旧/新路径，并通过
  `AssetServer::rebase_path` 把同一 GUID 的已加载槽从旧路径改绑到新路径：
  `AssetId`、值和已有 Handle 保持不变，`get_path(id)`、路径查询、带 label 的子资产
  登记和 loader dependency 反向索引一起移动。
- 项目不再启用旧加工入口：所有 `.glb.meta` 的 `asset` 是 `Ignore`（源不是资产），
  新导入默认也写 `Ignore`；仓库 `res/` 下已没有 `asset: Process`。旧 `AssetProcessor` /
  `MeshProcessor` / `TextureProcessor` 代码留作显式 opt-in 的兼容层，其测试自行
  构造 legacy Process 元数据，不依赖当前项目文件。
- 运行时值类型通过 `ProjectAssetType` 声明自己的项目类型：texture / shader / material /
  mesh / audio / font。
- `kairos_graphics`：
  - `SerializedMaterial` 使用 `AssetRef`，`MaterialLoader` 通过 `LoadContext::try_load_ref`
    解析 Shader / Texture。
  - `TextureAssetLoader` 直接从规范 PNG 和 `.png.meta` 的 `Load` 设置生成 `Texture`。
  - `MeshLoader` 从 `.mesh` 的规范 `AssetValue::Mesh` 生成运行时 `Mesh`；旧的加工
    `mesh_bin` loader 是 `ProcessedMeshLoader`。
  - 渲染管线默认白纹理改为白纹理资产的 GUID。
- `kairos_engine::KairosGame` 的材质、音频、Ball 网格都通过 `AssetRef` 加载；
  `.audio` 通过 `AssetRef` 指向 `audio_source`（原始 `.ogg`/`.wav`），不再存
  `source_path`。`SerializedAudioAsset` 只有这一种形态；旧的纯路径 `source_path`
  形式不再由 loader 解析。
- `kairos_asset::import` 使用 `.meta` 的 `project` 读写导入账本；
  `AssetIndex` 建在 `AssetCatalog` 上。`.meta` 是编辑器伴生文件，移动/改名/删除随文件走。
- 现有 `res/` 的 53 个资产（4 mesh、10 texture、17 material、11 shader、2 audio、
  9 audio_source）都有 `.meta` 的 GUID 与稳定类型；4 个 `.glb` 只有源账本。

## 运行时产物的未来边界

当前 `ProjectAssetResolver` 返回规范 `.png`/`.mesh` 路径，让开发期可直接加载。
发行版可以在同一个 seam 上换成 cooker：按 `(AssetGuid, 内容指纹, 设置, 平台)` 生成
压缩纹理/烘焙网格到 `Library/`，再由 `ProjectAssets` 的 resolver 返回该派生地址。
`AssetRef`、游戏组件、目录和工具不需要改格式；消费者只拿 `Handle<T>`，不检查源后缀。
派生产物无项目记录、无 GUID、可重建；生成清单不属于项目 `.meta`。目前只预留此缝，
尚未实现压缩与跨平台变体。

## 验证

- `cargo test-fast`
- `cargo check --workspace --all-targets`
- `cargo test -p kairos_editor_app --bins`
- 覆盖：目录拒绝重复 GUID/缺文件/空类型/类型冲突/导入类型不一致；移动 `meta` 后引用
  仍解析；材质经引用加载 Shader 与 Texture；规范 `.mesh` 经 GUID 加载；现有资源可被
  目录和现有材质引用验证。

## 下一步

- 实现 `Library/` 的按 GUID/指纹的 cook cache 与压缩纹理/网格 cooker；这是
  resolver 后的新实现，不改 `AssetRef` 格式。
- “复制资产”的底层原语 `duplicate_asset_file` 已实现：复制值与 `.meta`、只把项目
  GUID 换新、保留 loader 设置、不复制源导入账本；尚未接到 UI 命令。
- 引用关系查询/悬空引用 UI。
- 继续收编或退役旧 `TextureLoader` / `MeshProcessor` 路径式编辑器；它们当前只作兼容，
  已不被项目默认 `.meta` 或新导入触发。

## 已撤回

- `.assetmeta` 独立项目记录文件（ADR 0022 合回单一 `.meta`）。
- 把 `asset_guid` / `asset_type` / `import_record` 放进旧 loader `.meta` 而无法表达
  加载设置与项目身份的分层（由统一 `AssetMeta.project` 解决）。
- `MeshDocumentLoader` 这个文档式命名。
- 纯路径 `SerializedAudioAsset` 与 GUID 形态合并为单一的 `SerializedAudioAsset`，只保留
  `source: AssetRef` 的 GUID 引用；`audio/serialize.rs` 的旧路径式读写一并移除。
- 旧路径式 `SerializedMaterial` 与 GUID 形态合并为单一的 `SerializedMaterial`；`.mat`
  只有 `shader` / `texture` 的 `AssetRef` 加 `render_state` 一种形态，旧
  `material/serialize.rs` 一并移除。
- Content 右栏的资产并排列表、树内展开 `.glb`、`AssetDocument` 中央台账。
