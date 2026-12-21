# 源文件 → 资产（Source file → assets）

> 2026-12-21 开工，同日按用户反馈收敛了存储与展示。决策见
> [ADR 0020](../../adr/0020-source-file-assets.md)。

## 现在对齐后的设计

- **Source file**（源文件）是磁盘上一个 importer 读取的文件（`.glb`、`.png`…），
  **Asset**（资产）是引擎里的一等对象。`.glb` 不是 Mesh，它产出 Mesh 子资产。
- **Asset 就是资产文件**。原生资产（如 Mesh）写成普通项目文件，默认与源文件同目录，
  如 `res/models/Ball.Sphere.mesh`。它和别的文件一起被扫描、排序、选中；**没有**
  「虚拟资产行」、没有 Content 专属列表、没有 `location` 字段。
- **值 / 身份的边界**：
  - `Ball.Sphere.mesh`：只放该 Asset 的 value（Mesh 的 primitives / 顶点 / 索引等）。
  - `Ball.Sphere.mesh.meta`：`asset_guid`（GUID 的权威）与加载描述。
  - `Ball.glb.meta`：源文件原有导入设置 + `import_record`（`source_fingerprint`、
    entries：`guid` 引用 / `kind` / `name` / `locator` / `base` / `source_lost`）。
  - `name` 来自文件名，`kind` 来自文件类型；资产文件不重复存 guid/kind/name。
- **关系只用 GUID 引用**，不记路径。目录里的 `guid → path` 索引是可重建的派生数据，
  没有中央台账；`Library/source_assets` 与 `sources.ron` / `documents/` 已删。
- **Project Tree 展示**：`.glb` 的现有 icon 不动；`.mesh` 用新加的网格资源 icon
  （`mesh_asset.png`，取自 Tuanjie `d_Mesh Icon`）；走普通后缀 → 文件类型表，正常按名字排序，
  不做「紧跟源文件」这种特殊排列。
- **第一版只物化 Mesh**。glTF 的 Model 还能解析/提取，但引擎还没有场景资产类型，所以
  不写 ImportRecord、不生成文件。Texture 不另造 `.texture`：`.png` 本身就是 Texture
  的资产/值，不复制第二份。
- **首次 import 自动**：boot 的 `check` 为每个没有 import record 的 `.glb` 创建
  `.mesh` 文件、`.mesh.meta` 与 `.glb.meta` 的 ImportRecord；随后请求一次普通的
  ProjectTree 重扫，新文件靠常规扫描出现。`Sync Sources` / `Export Changes` 保留。
- **`.meta` 格式**：`AssetMeta` 增加可选字段 `asset_guid` 与 `import_record`；
  现有 loader/processor/settings 保留。资产 `.mesh.meta` 用 `asset: Ignore`（不在旧
  processor 管线里）。

当前仓库里的四个样例 glb 已 seed：
`Ball.Sphere.mesh`、`Cube.Cube.001.mesh`、`Plane.Cube.001.mesh`、
`Suzanne.Suzanne.002.mesh`，各带 `.meta`；四条 `.glb.meta` 已有 ImportRecord。

## 已落地的模块

- `kairos_asset::import`：`AssetGuid`、`AssetKind`、`SourceLocator`、`Fingerprint`、
  `ImportEntry` / `ImportRecord`、`classify`、candidate 匹配与 identity conflict。
- `kairos_graphics::gltf_source`：glTF inventory，读 extras guid 与全部 glTF kind。
- `kairos_graphics::gltf_extract`：八种值的提取 + Mesh 的 export round-trip；
  第一版 import 只使用 Mesh 的提取。
- `kairos_editor_app::source_assets`：资产文件读写、`AssetIndex`（guid → path，
  每次从文件扫描重建）、import、plan/apply reimport、conflict 决议、export；
  `asset_fingerprint(name, value)` 是与 base/source/local 比较的内容指纹。
- `kairos_editor_app::source_sync`：boot 自动 import、按源文件 `.meta` 的 record 汇总、
  显式 reimport/export、冲突弹窗数据与解决；import 后发出普通 `ScanRequested`。
- `kairos_editor_core::source_sync` + reducer + component dialog：冲突/失败 modal；
  `SourceAssetSummary` / `IndexLoaded` / `location` 的旧索引已删。
- `kairos_editor_core::project::file_type`：`mesh_asset` 文件类型（后缀 `mesh`），
  icon 为 `mesh_asset.png`（dark/light 各一份）；`.glb` 的 `mesh` 文件类型不改。
- `kairos_asset::meta` 的 `AssetMeta` 扩展：见上。

## 验证

- `cargo test -p kairos_editor_app --bins`（导入文件/meta 边界、index、reimport、
  conflict/export、boot import 后重扫）
- `cargo test-crate kairos_editor_core`（文件类型/Project 测试）
- `cargo test-crate kairos_editor_component`
- `cargo test-crate kairos_asset`（`AssetMeta` 新字段）
- `cargo check --workspace --all-targets`

## 下一步 — 文件操作

- 先让资产文件走普通文件操作：重命名/移动必须带着 `.meta` 一起走（现有 companion
  规则），GUID 不变；删除资产文件后，源文件 ImportRecord 指向的对象变 `LocalMissing`。
- 不要用文件名当身份；源 `.meta` 仍只引用 guid。
- 多人协作的防护**这轮未做，先记 TODO**：
  - 构建 `AssetIndex` 时重复 GUID 的检测/报错（复制了带 `.meta` 的资产会撞）；
  - 缺 `.meta` 的 `.mesh` / `.meta` 指向的 asset 文件消失的明确错误；
  - 两个分支同时首次导入同一 `.glb` 的合并策略（`.glb.meta` / `.mesh` add/add 冲突）。
  - 旧编辑器的 `Library/asset_registry.toml` 不接入新方案。
- `Model` / 其它 kind 的资产文件：等引擎有对应类型再接；`Texture` 不造 `.texture`。
- 新 `.mesh` 文件还没有接运行时 AssetLoader（旧 MeshProcessor/`.glb` 线仍在）。

## 不做 / 已撤回

- Content 右栏的资产并排列表与测试：已撤（用户：不要 Content）。
- 树内展开 `.glb`：不做（用户明确否决，并排 = Project Tree 里同级的普通文件行）。
- `AssetDocument` / `Library/source_assets` / `sources.ron` / `documents/<guid>.ron`：已删。
- `AssetDocument.location`：已删。
