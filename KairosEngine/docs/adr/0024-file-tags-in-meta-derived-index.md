---
Status: accepted
---

# 文件 Tag 存在 .meta，索引派生，不做全局 Tag 表

> 2026-12-25 与用户对齐并实现。设计与交互见
> [docs/plan/file-tags/README.md](../plan/file-tags/README.md)。

## 背景

文件需要多个带层级的 Tag，且要能在 ProjectPanel 与 Library Browser 的
右键菜单里枚举“现有 Tag”，并在搜索和悬停 tooltip 里使用。一个独立的
Tag 定义表会成为 `.meta` 之外的第二份真相源；同步导入、发布、库共享时
要额外维护它。另一方面，ProjectPanel 搜索与 Library 搜索的范围不同，
不能把两种范围的 Tag 混成一棵全局树。

## 决策

1. **`.meta` 是唯一持久真相源。** Tag 写在 `.meta` 顶层的
   `tags: Vec<String>`，值是完整路径；`/` 只表达显示层级。字段缺省等于
   空，旧 sidecar 可直接读。Tag 不属于 `AssetIdentity`、loader settings
   或 `EntryDigest`。
2. **任意普通文件可打 Tag。** 没有 `.meta` 时创建无 `asset` action 的
   metadata-only sidecar。`AssetMetaMinimal.asset` 因此是 `Option`；资产
   server / processor 对 missing action 走与没有 `.meta` 相同的默认
   loader 路径，绝不把 Tag 当成 `Ignore`。已有 `.meta` 的 Tag 编辑把
   `project`、`processed_info`、`asset` 作为原始 RON 保留，保证 loader
   配置不被重写。
3. **现有 Tag 是派生的。** 内存 `TagIndex` 从 `.meta`（或 Library 快照）
   建立，用去重 `TagPath` 与每文件 `TagId` 列表存储；不是额外落盘的
   registry。首次项目扫描后后台全量建立一次，之后由 watcher 变化路径和
   扫描 `.meta` 集合差增量补读；库扫描把 Tag 搭进现有 `LibrarySnapshot`
   和 `LibraryFile::tags`。`Create Tag…` 即“创建并指派到当前文件”；
   最后一个使用者移除后从现有列表消失。
4. **范围按视图分。** ProjectPanel 的 Tag 菜单是当前项目与所有已绑定
   Library 快照的并集；Library Browser 只列当前选中的 Library。在
   ProjectPanel 点一个只在 Library 出现的 Tag 只写项目 `.meta`，不修改
   库。Library 的 Tag 编辑是本地库源文件的修改，走现有 scanning gate、
   重扫和 `kairos.library.index` 重写；Git 仍只读。
5. **搜索与展示共用同一规则。** 裸词匹配名字/相对路径或任意 Tag 路径；
   `tag:` 只匹配 Tag 路径；统一大小写不敏感子串与逐词 AND。ProjectPanel
   的跨 Library 搜索尚未实现，接入时库结果沿用相同规则。Tooltip 在
   Content 网格追加 `Tags` 段，列表和树只给有 Tag 的行新增该段。
6. **菜单是 `Tag` 子菜单而不是多层子菜单。** 它包含 `Create Tag…`、筛选、
   按 `/` 展开的树和选中文件的三态 checkbox；点击 Tag 后菜单保持打开。
   输入规则为 UTF-8、非空段、无 `.`/`..`/段内空白/控制字符，大小写不敏感
   判重。

## 考虑过的替代

- **独立 Tag 表（项目级或全局）**：容易支持未使用定义和全局重命名，
  但要与 `.meta` 双向同步，并在导入、更新、库发布里另走一套身份。
  v1 不做；需要时再引入定义/注册表。
- **每次菜单打开或搜索按键扫描所有 `.meta`**：会随项目/库规模产生文件
  I/O，且搜索每次按键都重建。改为后台一次 + 增量派生索引。
- **把 Tag 放进 `ProjectRecord.asset` 或 loader settings**：会把展示
  元数据和资产身份/内容摘要绑在一起，且无法让无资产身份的文件带 Tag。
- **给没有 `.meta` 的文件直接写 `Ignore`**：会禁用原本可被 loader 处理的
  文件。用 missing action 表示 metadata-only，loader 走默认路径。

## 后果

- 新增 `TagPath` / `TagIndex` / `TagState`、`search_with_tags`、project 的
  Tag 读写 action/effect，以及 app 的 `tag_io` 读写；`AssetMetaMinimal`
  的 `asset` 从 required 变 optional，所有消费者需显式处理 missing。
- `LibraryFile` 多出 `tags: Vec<String>` 且进入索引；这会让带 Tag 的旧索引
  需要 Repair/重写，Tag 内容本身仍不进入 `EntryDigest`。
- ProjectPanel 的 Tag 菜单还要读 `AssetLibrariesState`；两面板共用
  `TagMenuState` 和 `tag_menu::contents`。Library 菜单操作通过
  `AssetLibrariesAction::SetTagRequested` 和 `LibraryFileOperation::SetTag`
  复用现有扫描/索引 gate。
