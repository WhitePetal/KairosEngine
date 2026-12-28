# File Tags（文件标签）设计

> **状态**：2026-12-25 已实现。术语是文件级 **Tag**（完整路径，例如
> `CombatSystem/Buffer`）；它既不是资产身份，也不是独立的全局 Tag 注册表。

## 1. 语义

- Tag 的值是完整路径；`/` 表示显示层级。`CombatSystem` 只是前缀时是分组，
  不是可勾选的 Tag；如果它也真的被某个文件使用，则同时是可勾选 Tag 和父级。
  一个文件可以同时拥有父 Tag 和子 Tag。
- 文件可以拥有多个 Tag；Tag 集合保存在该文件 `.meta` 顶层的 `tags` 数组，
  去重并按大小写不敏感路径排序。空集合不写该字段，旧 `.meta` 无需迁移。
- Tag 属于文件级元数据，不属于 `AssetIdentity`，不进入 loader 定义、
  `EntryDigest` 或库内容同步的冲突判断。改 Tag 不表示资产内容被修改。
- 任意普通文件都能打 Tag，不要求它已经是资产或已有 `.meta`。第一次打 Tag
  可以生成 metadata-only `.meta`：没有 `project` 记录，也没有 `asset`
  action。这个 sidecar 的 loader 语义与“没有 `.meta`”完全相同（使用
  type/extension 默认 loader），不能写成 `Ignore` 否则会禁用可加载资产。
- 文件夹没有 Tag；空白处的右键菜单没有 Tag 子菜单。

### 路径规则

- UTF-8；按 `/` 分段，段两端空白会 trim。空路径、空段、`.`、`..`、
  段内空白和控制字符被拒绝。
- 比较/搜索大小写不敏感；创建时保留第一次出现的写法，后续大小写变体
  使用同一规范拼写。
- 没有独立的持久 Tag 表。Tag 由文件的 `.meta` 使用产生；没有任何文件
  使用后，它从“现有 Tag”列表和搜索索引消失。`Create Tag…` 等于创建并
  加到当前选中文件。

## 2. 派生索引与生命周期

`TagIndex` 是内存派生缓存，不是第二份真相源。它用 `TagId` 引用去重后的
`TagPath`，每个文件只存紧凑的 ID 列表；Tag 前缀树从不同的 Tag 路径生成，
不按文件复制。

- **项目打开**：首次文件树快照完成后，后台读取现有 `.meta`（只读 `.meta`，
  不读全部文件内容），生成项目 Tag 索引。期间菜单显示
  `Loading tags…`，不把空索引说成没有 Tag。没有 `.meta` 时无需发一次空读。
- **外部改 `.meta`**：watcher 给出的变化路径只读受影响的 `.meta`；
  文件增删/重命名通过扫描前后 `.meta` 集合差补读。普通目录树重扫不会
  全量重建 Tag 索引。
- **Tag 编辑**：host 写完后用返回的每文件 Tag 列表增量更新；写入失败不
  改索引。一次只能有一个 Tag 编辑在途，索引首次加载/增量加载期间编辑禁用。
- **Library**：现有库扫描本来就读取每个 `.meta`，Tag 在同一趟进入
  `LibraryFile::tags` 和 `kairos.library.index`。Library 快照替换后浏览器
  从快照重建自己的一份 TagIndex；不驻留跨库的全局定义。
- **搜索缓存**：搜索结果的 cache key 含 TagIndex 的 revision；Tag 改变会
  使当前结果重新计算。菜单、搜索和 tooltip 都不按帧读文件。

## 3. 右键菜单与交互

ProjectPanel 和 Library Browser 共用一个 `Tag` 子菜单：

- 顶部依次是 `Create Tag…` 和 `Filter tags…`，下面按 `/` 展开层级列表；不再
  显示文件数。只对文件生效，多选中的文件夹被忽略。只在真实位置出现的 Tag 有
  checkbox；纯前缀没有。分组展开箭头使用与 Project 树相同的矢量图标，不依赖
  字体字形。
- 层级用每级 16px 缩进、展开分组从箭头列引出的竖向引导线和分组强调标题表达。
  本身也是真实 Tag 的父级与纯前缀分组共用同一套分组视觉，只是保留 checkbox
  和点击勾选能力；分组始终由 `/` 路径自动派生，没有独立 Group 实体。
- 菜单宽度按输入控件和最宽 tag 行动态测量，并限制在 160–320px；输入栏随菜单
  宽度伸展，超长路径在行内截断，悬停显示完整路径。
- checkbox 是当前选择的聚合状态：全部有 = 勾选，全都没有 = 未选，
  部分有 = indeterminate。点击部分状态会加到全部文件；全部已有则从全部
  移除。勾选立即请求写入，菜单保持打开以连续加多个 Tag。
- `Create Tag…` 打开内联输入框，路径校验实时显示错误；确认后创建并加到
  所有当前选择文件。路径已存在时复用规范拼写，不创建重复项。
- 关闭菜单才清空筛选、展开状态和创建输入。

**范围**：

- ProjectPanel 的 `Tag` 菜单列出项目 Tag 与所有已绑定 Library 快照中的
  Tag 并集；选中只在 Library 出现的 Tag 时，只把同一路径写进项目
  `.meta`，不改 Library。
- Library Browser 只列当前选中的 Library 快照中的 Tag。
- Library 的编辑与其它浏览器文件操作共用每库 scanning gate；只有本地库
  的浏览器可写（Git 库的浏览器仍只读）。写 `.meta` 后重扫、重写 `kairos.library.index`，
  其他绑定项目 Refresh 后看到新快照。Library 搜索只读当前选中库。
- ProjectPanel 的跨 Library 搜索（`Asset Libraries` 开关，M2）已于 2026-12-27 接入；
  `tag:` 与裸词的 Tag 匹配同时作用于项目和库结果，沿用同一套语法。

## 4. 搜索

在两个搜索框里共用同一语法：

- `tag:CombatSystem` 只按 Tag 路径做大小写不敏感子串匹配，因此包含
  `CombatSystem/Buffer` 等后代；`tag:CombatSystem/Buffer` 收窄。不引入
  `t:` 的逗号 OR；多个 `tag:` 仍逐词 AND。
- 裸词除原有的名字/相对路径匹配外，也匹配任意 Tag 路径，例如 `buffer`
  命中带 `CombatSystem/Buffer` 的文件。`-` 排除同时作用于所有字段。
- `t:` 与 `p:` 的语义不变；`p:` 不读 Tag。空 `tag:` 和输入过程中未完成
  的 `tag:` 按既有规则忽略，不把结果闪成空。
- 原有 SearchScope 不变。ProjectPanel 打开库搜索后的库命中沿用原设计
  只包含 Library entry（不可导入的源文件仍只在 Library Browser 搜索中）；
  该功能未实现前，项目外 Tag 不参与 ProjectPanel 搜索。

## 5. Tooltip

无 Inspector Panel，所以文件 Tag 展示在悬停 tooltip：

```text
combat_system.rs

Tags
CombatSystem / Buffer
CombatSystem / Cooldown
```

- Content 网格保持“完整文件名”tooltip，再追加 `Tags` 段。
- Content 列表原本没有 tooltip；只有带 Tag 的行增加 Tag 段。文件树同理。
- 没有 Tag 的文件保持原来的 tooltip（网格显示完整名，列表/树不新增）。
- tooltip 只读，不做点击筛选或编辑；多条 Tag 按规范排序全部展示。

## 6. 代码落点

- `kairos_asset::meta`：`AssetMeta` / `AssetMetaMinimal` 的顶层 `tags`；
  `AssetMetaMinimal.asset` 为 `Option`，missing 表示 metadata-only。
- `kairos_editor_core::project::tag`：`TagPath`、`TagIndex`、`TagState`。
- `kairos_editor_core::project::search`：`search_with_tags`、`tag:`、
  裸词 Tag 匹配。
- `kairos_editor_core::reduce::project`：首次全量、增量补读、写 Tag 的
  generation 协议。
- `kairos_editor_app::project::tag_io`：读写 `.meta`。编辑时把
  `project` / `processed_info` / `asset` 保留为原始 RON，不改 loader
  settings；空 tag-only sidecar 清理掉。
- `kairos_editor_component::panels::project::tag_menu`：两个面板共用的
  Tag 子菜单、筛选、层级树、三态 checkbox、Create 表单与 tooltip 文本。
- `kairos_editor_asset_library` / `app::asset_library::scan`：快照和索引中的
  `LibraryFile::tags`；`LibraryFileOperation::SetTag` 与现有扫描/索引刷新
  路径共用。

## 7. 本期不做

不设独立 Tag 定义表/管理器，不做 Tag 的全局重命名、合并、删除、颜色、
图标、排序或文件夹 Tag；ProjectPanel 的跨库搜索已随 M2 接入，库结果直接
读取各库快照的 `LibraryFile::tags`，沿用同一套 `tag:`/裸词语法。导入/更新/
发布接入时再决定 Tag 在 Project 与 Library 之间的所有权（本期 `.meta`
随文件保存，Update 不覆盖本地 Tag）。
