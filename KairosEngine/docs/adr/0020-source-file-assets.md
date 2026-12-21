---
Status: accepted
---

# 复合源产出独立资产：`.glb` 不是网格，身份在资产上

> 2026-12-21 后续（[ADR 0021](./0021-project-asset-records-and-references.md) /
> [ADR 0022](./0022-single-meta-and-runtime-artifacts.md)）：持久身份、稳定类型、导入账本
> 与 loader/加工配置统一在同一条 `<file>.meta` 的不同字段里。本文关于源文件、子资产、
> 三向同步和语义指纹的模型不变。

> 2026-12-21 与用户确认。它推翻「文件 = 资产」的隐含前提：一个源文件可以产出多个
> 一等资产，`.glb` 是其中最常见的复合源。`.png`、`.mat` 是「一个源产出一个资产」
> 的退化情形，不另立规则。

> 同日第二轮对齐：资产不是 `AssetDocument`，也不住 `Library/source_assets` 的
> documents 目录。每个资产就是自己的资产文件；身份在它的 `.meta`，值在资产文件里；
> 源文件与子资产的关系在源文件的 `.meta`（`import_record`）。`location` 字段删掉——
> 资产文件的路径就是它的位置。

## 背景

今天的 `kairos_asset` 按「一个文件 = 一个 loader 的一个根资产」工作：`AssetPath` 是
路径加一个由 loader 起的 `#label`，`GltfMeshLoader` 从 `.glb` 里取第一个场景的网格。
`.glb` 里其实有网格、骨骼、动画、材质、灯光；按文件类型只能把它整份当 Mesh，既不能
按真实类型归类，也不能单独移动或编辑。照 Unity 的 FBX 子资产做法（file id 绑在源文件
上、只读、不能移动）同样不行——那只是把「一个文件一个身份」换成了「一个 file id 一个
身份」，依旧不是资产自己的身份。

## 决策

1. **源文件、资产、导入记录是三个概念，不合并。**
   - **Source file**（源文件）：磁盘上的一个文件，importer 从中产出零个或多个资产。
     `.glb` 是复合源；它不是一种资产，更不是「网格」。
   - **Asset**（资产）：引擎里独立存在的有类型内容对象——持久的 `AssetGuid`、一个
     `AssetKind`（Mesh / Skeleton / AnimationClip / Material / Texture / Model…）、自己的
     名字、自己的资产文件。**身份在资产旁的 `.meta`，值在资产文件里，位置就是文件路径。**
   - **Import record**（导入记录）：源文件 ↔ 它产出资产的持久台账。每条
     `ImportEntry` 记 `guid`、`kind`、名字、来源定位符（**source locator**）和上次同步
     成功的指纹（**base**）。它写在**源文件的 `.meta`** 的 `import_record` 字段，不是
     中央的 `sources.ron`；entry 只引用 `guid`，不记路径。
2. **`AssetKind` 与 `FileType` 是两张表。** FileType 管文件怎么显示、怎么打开，按
   后缀族；AssetKind 管内容实际是什么。对 `.png` 两张表恰好对上，对 `.glb` 不是：
   一个文件产出多个 kind。Content 的资产条目按 kind 分类，不按后缀。
3. **`.glb` 不是「集合资产」。** 导入后它在引擎里的表示是：子资产各自是第一等资产；
   节点层级是一个 `Model`（组合）资产，只持有节点变换和对 Mesh / Skeleton /
   AnimationClip / Material 的引用。`.glb` 文件仍然是**源**——标准 glTF，外部工具可改，
   **不是保存这些资产文件的地方**：把字节从 glb 里拆出去，它就不再是能让 Blender 打开
   的 glb 了。
4. **子资产实体化（方案 A）。** 导入产出的每个资产有自己的**资产文件**、自己的
   `AssetGuid`（在 `<asset>.meta`），可移动、可编辑、可被引用。它跟 `.glb` 的关系是
   provenance（来源），不是「装在一个容器里」。资产文件是项目里的普通文件：Project
   Tree 的扫描、排序、选择、以后的文件操作都不为它单开规则。
   `AssetPath#label` 只是加载期地址（loader 给的），**永远不是身份**。
5. **同步是三向比较，有 base。** 对每个导入条目比较三份指纹——base（上次同步）、
   当前源、当前资产：只有一边变了 → 自动拉（reimport）或推（export）；两边都变 →
   能按字段三向合并就自动合，否则冲突；两边改成同一结果 → 只需 rebase。冲突或失败
   弹窗，由用户在 base / 源 / 本地之间做决定，不自动挑赢家。
6. **reimport / export 是显式动作，不是保存即自动。** reimport 是 all-or-nothing：
   先解析源、校验 candidate，通过后才一次性提交；解析或写出失败保持现有资产原样并
   弹窗说明。export 只写 glTF 能表达的那部分，未动的字段与扩展原样保留（round-trip）。
   引擎独有、glTF 表达不了的字段只属于资产文件，不参与双向。
7. **身份跟着文件走。** export 时把 `AssetGuid` 写进对应 glTF 元素的 `extras`
   （`kairos_asset_guid`），这样在 Blender 里改名、重排仍能认回同一个资产。工具丢掉
   extras 时，用导入记录的 locator + 指纹回退；仍不能确定就弹窗——**绝不按数组下标
   或名字悄悄匹配**。源里新出现的 → 新资产；源里消失的 → 资产保留并标「来源丢失」，
   不自动删除。
8. **指纹是语义的，不是文件哈希。** 判断「源变了」不能拿整个 glb 的 hash——Blender
   重存一遍可能整个文件都变。每个条目记的是内容指纹；整个源文件的指纹只作便宜的
   「有没有任何变化」的门。watcher 要忽略自己 export 写出的回声。

9. **资产文件与 `.meta` 各管一类数据。**
   - 资产文件（如 `Ball.Sphere.mesh`）：只放该 Asset 的 value（Mesh 的 primitives、
     顶点、索引、per-primitive 材质引用）。
   - `<asset>.meta`：只放身份与加载描述。`asset_guid` 是 GUID 的权威值；不是值数据。
   - `<source>.meta`：只放源侧的导入设置与 `import_record`（source fingerprint、entries
     的 guid 引用 / locator / name / base / source_lost）。
   - 名字来自资产文件名；`kind` 来自资产文件的后缀 / 文件类型表。资产文件不重复存
     guid、kind、name。

10. **第一版只物化 Mesh。** glTF 的 `scene/<i>` 已经能被解析/提取为 Model，但引擎还
    没有 Model 对应的场景资产类型，所以不进 ImportRecord、不生成文件。Texture 走
    「单输出源」：`.png` 本身就是 Texture 资产与其 value，不在旁边再造 `.texture`；
    只有作为复合容器的 `.glb` 才拆出 `.mesh` 子资产文件。

## 考虑过的替代

- **Unity/Tuanjie 的 FBX 子资产**：file id 绑在源文件上、不可移动不可编辑——被否决的
  正是这一点。`#label` 是同一种东西的翻版。
- **把 `.glb` 做成持有子资产引用的集合资产**：集合和源各自声称是权威，双向同步就变
  成没有 base 的「谁最后写谁赢」；glb 是交换格式，没有稳定 id 可依。真正只存引用的
  集合是 Model 组合资产，不是 `.glb`。
- **覆盖层（overlay）**：数据仍在 glb，只另存修改。它保住了 glb 单一数据源，但「资产
  可移动、可编辑」只剩下影子；改一次 glb 就重算所有覆盖层。用户取方案 A。
- **保存即自动双向同步 / 自动选源或选本地**：没有 base 无法区分「谁改的」；自动挑赢家
  等同于丢数据。改为显式 reimport/export + 冲突弹窗。
- **按名字或数组下标匹配**：改名、重排是外部工具最常做的事；只保留 extras + 台账
  locator 的线索，仍不确定就让用户决定。

## 后果

- `kairos_asset::import` 是这套模型的纯领域层：`AssetGuid`、`AssetKind`、
  `SourceLocator`、`Fingerprint`、`ImportRecord`、`classify`。不依赖 glTF。
- glTF 的解构在 `kairos_graphics::gltf_source`：一个 `.glb` 产出 `mesh/<i>`、
  `material/<i>`、`image/<i>`、`skin/<i>`、`animation/<i>`、`camera/<i>`、`scene/<i>`
  的条目清单（kind、名字、locator、`extras` 里的 guid）。现在的 `GltfMeshLoader` /
  `MeshProcessor`（第一场景第一个网格）是等待退役的占位实现，不是新模型的地基。
- 一次导入里 loader 的 labeled asset（`AssetPath#label`）仍然可以存在，但它只是**一次
  加载**里的地址；持久身份、移动与跨次同步都走 `AssetGuid` / `ImportRecord`。
- Project Tree 不引入「虚拟资产行」：资产文件被普通文件扫描看到；`FileType` 按后缀
  给出网格资源图标（`.mesh`）与当前 `.glb` 文件图标。
- 资产索引 `guid → path` 是可重建的派生数据，不在磁盘上另立台账。多人协作时要防的
  重复 guid / 缺 `.meta` / 两分支同时首次导入等检查本轮未做，记在计划 TODO。

## 关联

- `docs/plan/source-assets/README.md` — 落地顺序与已落状态。
- [`kairos_asset/CONTEXT.md`](../../kairos_asset/CONTEXT.md) — 新词表。
- ADR 0002（`.meta` 边车）、ADR 0017（`Library/` 成品根）：`.meta` 增加可选的
  `asset_guid` 与 `import_record` 字段；`AssetGuid` 不在 loader settings 里。
