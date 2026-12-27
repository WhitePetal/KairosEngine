# ProjectPanel：Content、Toolbar 与搜索（Unity/Tuanjie 对齐）

> **状态**：需求由用户提出（2026-12-22），本文是先想清楚组件/widget 后的落地契约。
> 归属：core（搜索语法、范围、缩放与 content 选中语义）/ widgets（搜索框、滑条、内容网格）/
> component（ProjectPanel 装配、样式）。旧 `kairos_editor` 不动。
>
> 需求原文要点：
>
> 1. Content 底部栏左侧展示选中的文件/文件夹目录，右侧展示缩放控制滑动条；
> 2. 缩放到最小时是竖着一行一行的元素，其他情况是网格展示 Icon + 名称；
> 3. 去掉 ProjectPanel 顶部 Collapse all / Refresh / Sync Sources / Export Changes
>    （Unity/Tuanjie 没有，普通用户不需要）；
> 4. 顶部做成 Unity/Tuanjie 的 Toolbar，带搜索栏；搜索范围可选（所有目录、之前选中的
>    文件/文件夹所在目录等），支持 `t: Material` 类型的匹配搜索；
> 5. 先组件/widget，再 Panel 布局，最后拼 Panel/Content。
>
> 参考：Unity 6.2 / 2022.3 Manual *The Project window*（toolbar、slider、list view、
> search scope）与 Tuanjie 2022.3 ProjectBrowser 的本地化字符串
> （`Search:` / `All` / `In Packages` / `In Assets`）与官方布局截图。

---

## 1. 最终布局

```
┌ Project ─────────────────────────────────────────────────────────────────────┐
│ + ▾  │                     🔍 Search              × │ 👁 (hidden files)     │  Toolbar 28 + 1
├──────────────────────────────┬───────────────────────────────────────────────┤
│ ▾ res                        │ res / models                                  │  Content header 26 + 1
│   ▾ models                   │ 搜索时：Search:  All │ In Assets │ …          │
│     ▣ Suzanne                │ ↕ 8 px top pad                                │
│     ▤ readme                 │ ┌───────┐ ┌───────┐ ┌───────┐                 │  Content grid/list
│   ▸ shaders                  │ │  ▣    │ │  ▤    │ │  📁   │                 │
│ ▸ scripts                    │ │Suzanne│ │readme │ │models │                 │
│ ──────────────────────────── │ └───────┘ └───────┘ └───────┘                 │
│ ▸ Library                    │                                               │
├──────────────────────────────┼───────────────────────────────────────────────┤
│ 12 items · truncated         │ res/models/Suzanne.png          ───●──────    │  Status 18
└──────────────────────────────┴───────────────────────────────────────────────┘
```

- **Toolbar**：左起 Unity/Tuanjie 同款**扁平** `+ ▾` Create 菜单触发（占满 28 px 工具栏高、
  无边框/圆角：18 px 粗加号 + 5 px 间距 + 9 × 6 小三角 caret，整组居中；hover 用
  `control_hover`、展开用 `selected_bg`；创建到当前目录）。搜索框不再是「居中 380 px」：
  它的左缘从 toolbar 中线**向右 16 px** 开始，右缘顶到眼睛前那条 1 px chrome 竖线，即填满
  右半条工具栏；因此放大镜和 placeholder `Search` 略偏中线右侧，右边一直顶到最右。框高
  22 px，含放大镜、placeholder 与有内容时的 `×`；窄面板按同一左锚点收缩，可用宽度 < 96 px
  时隐藏。右端隐藏文件眼睛开关（Unity 眼睛图标，位置与语义不变）。原四个文字按钮全部移除；
  能力移入主菜单 `Assets`（见 §1.1）。
- **Content header**：26 px 高。不搜索时仍是面包屑（`Project / res / models`，每段可点 =
  `Navigate`）。搜索时换成 Profiler 同款的**扁平分段**：`Search:  All  In Assets  In Library
  Selected folder`，四个按钮满 26 px 高、无边框无圆角，静止透明、hover `control_hover`、选中
  `selected_bg`；相邻按钮之间是满高的深色 1 px 竖线（`scope_divider`，不是描边）。Content
  窄到放不下整行时，折叠为 `Search: <当前 scope> ▾` 下拉菜单，四项仍可达。
- **Content body**：与 header 关闭线之间留 8 px（`content_grid_top_pad`），再开始第一行。
  当前目录的直接子项；或搜索命中项（平铺）。最小缩放（`content_icon_size == 0`）
  是每行一个元素的列表；其余是 Icon + 名称网格。空目录显示 `This folder is empty`
  （Tuanjie 原字符串）；无结果时显示 `No results`。网格 tile 之间横纵各留 **8 px** 间隔
  （`content_grid_column_gap` / `content_grid_row_gap`）：选中与 hover 的填充互不相连，
  点击间隔处算空白。
- **Status bar**：整行仍按左右两栏在分栏线处分割。
  - 左半（树）：非搜索时 `N items`（+ `truncated`）；搜索时 `N results`（+ `truncated`）。
  - 右半（Content）：左侧显示选中项的完整相对路径（`项目名/相对路径`；多选 `N selected`；
    无选中显示当前目录）；右侧是缩放滑条。错误文字仍在右侧、滑条左边，优先于路径显示。
- 面板保持 `scroll_bars = [false, false]`：树、内容网格、弹层各自滚动/定位。

### 1.1 从 Project 顶部移走的四个按钮

| 按钮 | 对普通用户的价值 | 去向 |
|---|---|---|
| Collapse all | 低：Unity 没有工具栏按钮；手工折叠即可 | 移入主菜单 `Assets ▸ Collapse All`（`CollapseAll`） |
| Refresh | 低：watcher 已自动重扫；Unity 在 `Assets ▸ Refresh` | 移入主菜单 `Assets ▸ Refresh`（`ScanRequested { Manual }`） |
| Sync Sources | 低：面向源资产工作流的高级操作，不是日常浏览 | 移入主菜单 `Assets ▸ Sync Sources`（`ReimportRequested`） |
| Export Changes | 低：同上 | 移入主菜单 `Assets ▸ Export Changes`（`ExportRequested`） |

主菜单新增 `Assets`（位于 `Edit` 与 `World` 之间），四项均保留原有 action 与测试语义；
ProjectPanel 顶部不再出现这四个文字按钮。`ProjectAction::CollapseAll` 等 core 能力不删。

---

## 2. 交互决策

### 2.1 搜索

- **入口**：Toolbar 搜索框。`Ctrl/Cmd+F` 聚焦并全选；输入即搜（无去抖、无索引）；
  `Esc` 按 Unity 搜索框语义一次清空并结束编辑（不再有“先清空保持编辑、再释放焦点”的
  两段式）；搜索激活但焦点在左树/内容网格（例如刚点完一个结果）时，Kairos 仍允许
  `Esc` 清搜索并保留树/网格焦点，下一次 `Esc` 由树/网格清选择（树与网格的 key filter
  都锁住 `Esc`，面板自己处理该键）。点 `×` → 清空并保持焦点。
- **结果位置**：Content 区平铺显示（Unity 行为），**不**过滤左树；左树保持完整。
  搜索中单击树行：`All` / `In Assets` / `In Library` 清空搜索并按树行选中/导航（不定位
  旧搜索结果）；`Selected folder` 保持搜索。`Selected folder` 范围始终跟随 `view.active`。
- **范围**（`SearchScope`，默认 `Assets`，对应计划 D2 的 `In Assets`）：
  - `All` — 整个工程，含 `Library`（所有目录）。
  - `Assets` — 所有非系统目录（`!tree.is_under_system`），即默认。
  - `Library` — 仅系统目录（`Library`）。
  - `SelectedFolder` — `view.active`（选中的文件/文件夹所在目录；没有选中时为根）之下的子树。
    搜索中选中结果用 `SelectContent`（不改 `active`），因此范围不会因点选结果而漂移；
    在左树改选目录/双击面包屑则范围自然跟随 `active`。
  - `All includes Library` 与 `In Library` 是 Kairos 对本地 `Library/` 系统目录的扩展；
    Unity/Tuanjie 的经典范围是 All / In Packages / In Assets / Selected folder。
- **语法**（`kairos_editor_core::project::search`，纯函数、表驱动测试）：
  - 空白分隔，逐词 AND；`-` 前缀 = 排除（`-t:meta` / `-p:tmp` / `-readme`）。
  - 裸词：名字子串（大小写不敏感）；含 `/` 时改为相对路径子串。
  - `t:` / `-t:`：按类型过滤。认 `FileType::id`（大小写不敏感，如 `t: Material`）、
    `FileType::label`（`t:mat`）、任一扩展名（`t:png`、`t:pptx`）；逗号 = OR（`t:mat,png`）；
    文件夹用 `t:folder`；未注册类型按扩展名匹配。还认 `FileType::search_aliases` 这层
    **用户向类型组名**：`t:audio` 同时命中 `.audio` 资产与 `.ogg`/`.wav` 音频源（无需知道
    内部 id `audio_source`），和 `t:mesh` 同时命中 `.glb` 与 `.mesh` 的已有行为一致；
    `t:audio_source` / `t:mesh_asset` / `t:glb` 仍可精确收窄，别名不改变行标签与图标。
    支持冒号后的空格（`t: Material`）。
  - `p:` / `-p:`：只在目录路径里匹配（文件不算名字；文件夹算自身路径），大小写不敏感子串。
  - 空/纯空白查询 = 不过滤；`t:`/`p:` 空值忽略该词。
- **可见性**：隐藏项（点文件、`.meta` 伴生）只有在 `view.show_hidden` 时才参与搜索；
  隐藏目录整棵子树跳过（与 `visible_rows` 一致）。
- **折叠**：搜索遍历整棵树，不依赖 `expanded`；命中项的祖先不在树里强制展开（搜索结果显示在 Content）。
- **顺序**：与树一致的显示顺序（文件夹在前、名字不区分大小写、根级系统目录最后），前序 DFS。
- **结果缓存**：`SearchQuery` 只解析一次（文本变化时）；筛选结果缓存在面板，键 =
  `(tree.revision, show_hidden, query, scope, active-when-SelectedFolder)`。
- **导航**：双击文件夹结果 / 双击树文件夹 / 点面包屑 → `Navigate` 并清空搜索；
  双击文件结果 → `OpenRequested`（搜索保留）。
- **选中语义**：内容网格/搜索结果单击走新 `ProjectAction::SelectContent { paths, mode }`：
  与 `Select` 同样的 Replace / Toggle 规则，但**从不改 `active`**；Shift 区间由面板在
  自己的可见顺序上展开成路径列表后以 Replace 发送（内容视图的顺序面板才知道）。
  `Select` 保持原语义（树单击仍更新 `active`）。
- **退出搜索定位**：搜索中选中结果后取消搜索（搜索框聚焦时一次 `Esc` 清空并结束编辑、
  `Esc` 失去焦点时由面板清空、点 `×` 或把查询删空）时，若仍有选中结果，面板发出
  `ProjectAction::Locate`：
  展开其折叠的祖先目录、把 `active` 切到其所在目录（文件与文件夹都以父目录为所在目录，
  使选中项本身在 Content 里保持选中可见），保留整组选择并把 anchor 跟到定位项；随后
  Tree 和 Content 都滚动到该行/格子。没有选中结果则只恢复原来目录视图。
  `F`（**Frame selected**，Unity/Tuanjie 手册快捷键）同样退出搜索并定位当前活动选中项；
  显式导航（双击文件夹结果、点面包屑、Create、非 Selected folder 的树行点击）直接清空
  搜索并去新目标，不定位旧选区。

### 2.2 Content 网格 / 列表与缩放

- 内容项 = 当前 `active` 目录的直接子项（`tree.children` 顺序，过滤隐藏项）；
  无 `active` 时是根的子项。文件夹使用 folder 图标（不区分开合，因为内容页不展开文件夹）；
  文件用类型图标；纹理用宿主缩略图，未就绪回退类型图标。
- **名称**：与树完全一致——文件夹显示完整名字；文件（无论类型是否注册）都显示不含扩展名的
  stem，列表模式右侧显示原扩展名 suffix，网格模式只显示 Icon + 名称。于是 `Cargo.toml`
  与 `Cargo.lock` 在树和 Content 里都显示为 `Cargo`，列表里分别是 `Cargo  toml` /
  `Cargo  lock`，网格靠图标区分（`.toml` 用专属齿轮页图标，`.lock` 仍是通用文件图标）。
  名称单行、按单元格宽度截断（…）。行内重命名的 buffer 与所见一致：文件夹编辑完整名字；
  文件编辑 stem、提交时面板补回原扩展名（所以改名不会改类型）——两个 pane 同一条规则。
  （2026-12-22 第四轮把此前「内容页未注册文件保留完整文件名」的特例改掉了，见 §9。）
- **缩放**：`ProjectView::content_icon_size: f32`（运行期状态，像 `tree_split` 一样属于 core
  视图意图，关标签页保留；不落盘，D13）。`0.0` = 列表；`24.0..=96.0` = 网格图标边长；
  默认 `48.0`。`ProjectAction::SetContentIconSize(f32)`：NaN 忽略；`<= 0` 归 0；
  其余 clamp 到 `24..=96`。
  - 滑条（状态栏右侧）是归一化 `0..=1`：0 → 列表；>0 → `24 + t * 72` px。
  - 拖拽中面板持本地值即时重排；松手发一条 `SetContentIconSize`；双击恢复默认 48。
  - 网格缓存/布局按 `(width, icon_size)` 计算：列距 `cell_width = icon_size + 30`，
    列数 = `floor(usable_width / cell_width).max(1)`，行距 = `icon_size + 4 + 16 + 8`。
    **tile 面**不是整格间距：横向 inset `column_gap / 2`（默认 4 px）后宽
    `cell_width - 8`，纵向只从底部扣掉 `row_gap = 8`（图标/标签位置不变）。所以列的
    pitch/图标/标签中心保持原值，而 tile 之间出现横纵各 8 px 的真实 gutter；选中/hover
    填充、点击命中区都用 tile 面，gutter 是空白。
- **交互**：单击选中（Replace）；Ctrl/Cmd+单击 Toggle；Shift+单击按当前可见顺序区间选择；
  空白处单击清空选择（空文件夹 / 无结果空态同样可点、可聚焦）；双击文件夹 `Navigate`，
  双击文件 `OpenRequested`；右键选中规则与树一致，复用现有行右键菜单（Create / Rename /
  Copy Path / Reveal / Delete）。
  键盘（网格有焦点时）：↑↓←→ 按列移动（没有选中时第一下落到第一项）、Home/End、
  Shift+方向扩展、Enter 打开、F2 重命名、Delete 删、Ctrl/Cmd+A 全选、Esc 清空选中。
  行内重命名复用面板现有 buffer/校验/错误文案。**单元格本身不是 Tab 停靠点**（只有整块
  网格是键盘焦点单元）；Tab 离开网格，`Esc`/方向键锁给面板。egui 的 focus-lock filter 晚
  一帧生效，所以 widget 在获得焦点的第一帧会撤销 egui 已排队的焦点漫游/失焦，保证点完单元格
  立刻按方向键或 Esc 不会跳去工具条/缩放滑条。
- **拖拽移动**（第四轮，与 Project Tree 同语义）：按住任一内容项（网格 tile 或列表行；若它
  在选区里则带上整个 top-level 选区）拖动 → tooltip 层幽灵（单名或 `N items`，带图标）；落点
  可以是 **Content 里的文件夹**（只认文件夹本身，文件不是落点），也可以是 **左树任意可见行**
  （沿用树规则：最近祖先文件夹 + 整个可见子树区域框）；反方向同样成立——左树的行可拖到
  Content 文件夹上。两个 widget 通过 `drag_active` 互相报告指针下的落点，面板统一解析/校验
  （非自身/自身子树、非同一父目录；同名冲突 → 现有 `Cannot Move` 弹窗）后发一条
  `MoveRequested`。拖动中高亮只在持有目标的那一栏画（Content 用 tile 的 `drop_fill` +
  `drop_stroke`，树用行 + 区域框）；指针贴近任一栏上下边缘时该栏自滚动（仅指针所在栏），滚轮
  也可滚动；源项被滚出视口后松手仍结束拖拽。搜索结果的平铺列表同样可拖（文件夹结果可作落点，
  自嵌套仍被拒绝）。拖拽不会同时触发单击、双击或右键。
- 列表模式行高 20、图标 18、名称 12、suffix 11（与树同一套 token）；网格默认图标 48、
  名称 12、单行居中截断。

---

## 3. 组件 / Widget 清单与契约

复用：`button::Button`（工具栏眼睛、scope tabs / compact scope 触发）、`menu`（Create
菜单、`Assets` 主菜单；第三轮新增 `menu_button_at_with`，Create 的手绘 `+ ▾` trigger 也走
同一 popup/id 契约）、`splitter::Splitter`、`modal::Modal`、`tree::TreeView`（左树不动）、
`ui_image`（图标/缩略图）、`text::TextStyle`（文字）。**新增三个 widget**：

### 3.1 `widgets::search::SearchField`（`kairos_editor_widgets/src/search.rs`）

```rust
pub struct SearchFieldStyle {
    pub background: Color32,
    pub focused_background: Color32,
    pub border: Color32,
    pub focused_border: Color32,
    pub border_width: f32,
    pub corner_radius: u8,
    pub text: Color32,
    pub placeholder: Color32,
    pub icon: Color32,
    pub text_size: f32,
    pub icon_size: f32,
    pub padding_left: f32,   // 放大镜及文字起点预留
    pub padding_right: f32,  // 清除按钮预留
}
pub struct SearchField<'a> { /* id, &mut String, style, placeholder */ }
impl<'a> SearchField<'a> {
    pub fn new(id: egui::Id, text: &'a mut String, style: &'a SearchFieldStyle) -> Self;
    pub fn placeholder(self, placeholder: &'a str) -> Self;
    pub fn show(self, ui: &mut egui::Ui, rect: egui::Rect) -> SearchFieldOutput;
}
pub struct SearchFieldOutput {
    pub response: egui::Response,
    pub changed: bool,
    pub submitted: bool, // Enter（聚焦时）
    pub escaped: bool,   // Esc（聚焦时）
    pub cleared: bool,   // 点 ×：widget 已清空文字
    pub focused: bool,
}
```

行为：圆角底 + 边框（聚焦/悬停时高亮）；左侧矢量放大镜；内嵌无边框 `TextEdit`
（支持 IME/复制粘贴/光标/全选）；空时显示 placeholder；有文字时右侧 `×`，点击清空并保持焦点；
聚焦时 `Esc`：有文字清空（`changed = cleared = escaped = true`），无文字释放焦点；`Enter`
置 `submitted`。面板用 `ui.memory_mut(|m| m.request_focus(id))` 实现 Ctrl+F；
widget 不抢焦点、不读 domain 类型。

### 3.2 `widgets::slider::Slider`（`kairos_editor_widgets/src/slider.rs`）

```rust
pub struct SliderStyle {
    pub track: Color32,
    pub track_active: Color32,
    pub handle: Color32,
    pub handle_hover: Color32,
    pub track_height: f32,
    pub handle_radius: f32,
    pub hit_height: f32,
}
pub struct Slider<'a> { /* id, &mut f32 (0..=1), style */ }
impl<'a> Slider<'a> {
    pub fn new(id: egui::Id, value: &'a mut f32, style: &'a SliderStyle) -> Self;
    pub fn show(self, ui: &mut egui::Ui, rect: egui::Rect) -> SliderOutput;
}
pub struct SliderOutput {
    pub response: egui::Response,
    pub changed: bool,
    pub drag_started: bool,
    pub drag_stopped: bool,
    pub double_clicked: bool,
    pub focused: bool,
}
```

行为：归一化值 clamp 到 0..=1；点击轨道跳转、按住拖动连续更新；左端精确为 0
（列表模式），右端 1；悬停/拖动高亮手柄；聚焦时 ←/→ 步进 0.05、Home/End 0/1；
双击只上报（由面板决定恢复默认），不自行改值；egui 因 Esc 中止拖动时也上报
`drag_stopped`（面板据此提交拖拽中已显示的值）；无 domain 类型。

### 3.3 `widgets::content_grid::ContentGrid`（`kairos_editor_widgets/src/content_grid.rs`）

```rust
pub struct ContentGridStyle { /* 颜色 + 度量 + drop_fill / drop_stroke；见源码，dark/light + 面板投影 */ }
pub struct ContentGridMetrics {
    pub list: bool,
    pub columns: usize,
    pub cell_width: f32,
    pub cell_height: f32, // 行 pitch
}
impl ContentGridStyle {
    pub fn metrics(&self, available_width: f32, icon_size: f32) -> ContentGridMetrics;
}
pub struct ContentGridItem<'a> {
    pub label: &'a str,
    pub suffix: Option<&'a str>,
    pub icon: Option<&'a str>,
    pub thumbnail: Option<egui::TextureId>,
    pub selected: bool,
}
impl<'a, Id: Copy + Eq + Hash> ContentGrid<'a, Id> {
    pub fn new(id_salt: impl Hash, items: &'a [Id], icon_size: f32,
               style: &'a ContentGridStyle,
               item: impl Fn(Id) -> ContentGridItem<'a> + 'a) -> Self;
    pub fn scroll_to(self, id: Id) -> Self;
    pub fn editing(self, id: Id, buffer: &'a mut String) -> Self;
    pub fn highlight(self, id: Id) -> Self;      // 拖拽落点：drop_fill wash + drop_stroke 内描边
    pub fn drag_active(self, active: bool) -> Self; // 任一栏拖拽在飞（含从 Tree 拖来）
    pub fn show(self, ui: &mut egui::Ui) -> ContentGridOutput<Id>;
}
pub struct ContentGridOutput<Id> {
    pub clicked: Option<Id>,
    pub double_clicked: Option<Id>,
    pub secondary_clicked: Option<Id>,
    pub secondary_pos: Option<egui::Pos2>,
    pub hovered: Option<Id>,
    pub focused: bool,
    pub background_clicked: bool,
    pub edit_committed: bool,
    pub edit_cancelled: bool,
    pub drag_started: Option<Id>,
    pub dragging: bool,
    pub drop_target: Option<Id>,
    pub drag_stopped: bool,
}
```

行为：`icon_size <= 0.0`（或非有限值）→ 列表（每行 icon + label + 右对齐 suffix，行高 20）；
否则网格（icon 居中在上、label 单行居中在下、按 `metrics` 换行）。`ScrollArea::show_rows` 只对
可见行回调 `item`；`scroll_to` 已完全可见则不动，否则居中；inline rename 与
`TreeView::editing` 同约定（Enter/失焦提交、Esc 取消、buffer 仍归面板）；点击空白
`background_clicked`；有自己的键盘焦点区域，点击（项或空白）聚焦并报告 `focused`；行/单元格
有 selected/hover 底色；单元格是非 focusable 的 `Sense::CLICK | Sense::DRAG`（Tab 不停留在
单元格上；`click_and_drag()` 还含 `FOCUSABLE`，会破坏「grid 才是键盘焦点单元」的既有契约）；
与 `TreeView` 一样双击帧同时报告 clicked 与 double_clicked（由面板定优先级）。
拖拽契约与 `TreeView` 对齐：`drag_started`（主键越过 egui 阈值）→ `dragging`（会话存 egui
memory，源项滚出视口仍保持）→ 松手帧 `drag_stopped`（`dragging` 已为 false）；`drop_target`
在拖拽中 / 松手帧 / `drag_active(true)` 时报告 `response.contains_pointer()` 的格子（含源项；
空白处 `None`）。`drag_active(true)` 用于从 Tree 拖来的外部拖拽：此时本 grid 仍报告落点并
在指针贴近上下边缘时自滚动，但 `drag_started`/`dragging`/`drag_stopped` 只描述自己的会话。
拖拽中的格子不再报 clicked；`highlight(id)` 画在选中/hover 填充之后、图标/文字之前，和树
`paint_row` 的落点样式一致。`TreeView::drag_active(bool)` 是同一契约的反向通道（树拖到
Content 时树仍报告落点并自滚动）。自滚动只作用于指针 x 落在本栏自己的 rect（`grid_rect` /
`tree_rect`，不是会横跨两栏的 `ui.clip_rect()`）内的那一栏。

---

## 4. 代码落点

| 层 | 文件 | 内容 |
|---|---|---|
| core | `project/search.rs`（新） | `SearchScope`、`SearchQuery`、`search()` 与表驱动测试 |
| core | `project/view.rs` | `content_icon_size` + 常量 |
| core | `project.rs` / `reduce/project.rs` / `project/selection.rs` | 导出 search；`SetContentIconSize`、`SelectContent`、`Locate` |
| core tests | `tests/project_search.rs`（新） | 语法、范围、隐藏、顺序；`SelectContent`/缩放 reducer |
| widgets | `search.rs` / `slider.rs` / `content_grid.rs`（新） | 三个新 widget + 各自 headless 测试 |
| component | `panels/project/style.rs` + `Preferences/Styles/ProjectStyle.ron` | 搜索框、滑条、网格、scope tab 的 token |
| component | `panels/project/content.rs` | 面包屑 / scope tabs、内容网格/列表、空态 |
| component | `panels/project.rs` | Toolbar（Create + Search + Eye）、搜索状态与缓存、网格交互/键盘/重命名/菜单、状态栏路径 + 滑条 |
| component | `toolbar.rs` | 主菜单新增 `Assets`（Collapse All / Refresh / Sync Sources / Export Changes） |
| component tests | `panels/project.rs`、`content.rs` 内测试 | 上述行为均以 `UiOut` action / 绘制文本断言，不测像素 |

## 5. 验收

- `cargo test-crate kairos_editor_core`、`kairos_editor_widgets`、`kairos_editor_component` 通过；
  `cargo check --workspace --all-targets` 通过。
- 缩放最左：列表（每个元素一行，icon + 名称 + suffix）；向右任意位置：网格（icon + 名称）。
- 状态栏：左树 side 计数；Content 左侧选中路径随选择变化；右侧滑条拖动即时改网格且松手一次 action。
- 顶部无 Collapse all / Refresh / Sync Sources / Export Changes；`Assets` 菜单仍可触发它们。
- 搜索：`Suzanne`、`t: Material`、`t:mat`、`t:mat,png`、`t: Material`、`-t:meta`、`p:res/models`、
  `res/mod` 命中预期；四个 scope tab 生效；`Selected folder` 跟随当前选中目录；搜索中点结果
  不改 `active`；`Esc` 清空；空态与结果计数正确；隐藏项遵循眼睛开关；折叠目录里的命中仍出现。
- 第二轮视觉修订（§7）：`+ ▾` Create 是 46 × 24 的带边框按钮且带 caret；搜索框 ≤ 380 px 且
  水平居中；Content 第一行与 header 之间 8 px；四个 scope 是带填充/描边的分段按钮，中间 3 条
  竖线、按钮间距 11 px（窄面板折叠为 scope 下拉）；对应 5 条回归测试通过。
- 第三轮视觉修订（§8）：Create 是 42 × 28 无边框扁平分段（18 px 加号 + 9 × 6 caret，5 px
  间距，hover/open 用分段填充）；搜索框左缘在中线右 16 px、右缘贴到眼睛前 1 px chrome 竖线
  （无 380 上限，< 96 px 隐藏）；scope 是满高 26 px 的无边框分段，3 条满高深色
  `scope_divider` 竖线分隔（零间距）；网格 tile 间横纵各 8 px gutter；`t:audio` 与 `t:mesh`
  一样覆盖源文件与资产文件（`audio` 别名），精确 id 仍可用；对应 6 条新增/重写回归测试通过。
- 第四轮（§9）：Content 网格 tile / 列表行可以拖拽——拖到 Content 文件夹、左树可见文件夹、
  反向从树拖到 Content 文件夹；幽灵 / 落点高亮 / 区域框 / 自滚动 / 同名冲突弹窗与 Tree 相同；
  多选拖整个 top-level 选区；搜索结果也支持；`.toml` 是注册家族（旧引擎齿轮页图标，
  dark/light 64²），Content 名称与 Tree 一致（所有文件 stem，列表 suffix，改名编辑 stem 并
  补回扩展名）；对应 core / widgets / component 回归全部通过。

---

## 6. 真机验收记录（2026-12-22）

按 `cargo build -p kairos_editor_app --bin kairos_editor_app` 启动编辑器后逐项操作验证：
搜索 `Suzanne` / `red` / `t: Material`（含冒号后空格）、四个 scope tab、`Ctrl/Cmd+F`
全选并聚焦、`Esc` 两步、搜索中点击结果不改 active、双击内容文件夹导航、缩放滑条
点击最左（列表）/ 右侧（网格）/ 拖拽（松手一次提交）/ 双击复位、状态栏选中路径、
`+` Create 菜单、主菜单 `Assets` 里的四个迁移命令。

截图见 [screenshots/README.md](./screenshots/README.md)。

---

## 7. 第二轮视觉修订（用户反馈，2026-12-22 下午）

真机看过后用户提了 4 条视觉问题，逐条落在布局 / token / widget 上：

| # | 用户反馈 | 修订与落点 |
|---|---|---|
| 1 | 左侧 `+` 按钮太小，且应带箭头才像菜单按钮 | Create 从 20 × 20 的裸 `+` 文本变成 **46 × 24 的带边框按钮**：16 px `+`、右侧 7 × 4 的下拉 caret、1 px `search_border` 描边、3 px 圆角；hover / 展开有底色（`control_hover` / `selected_bg`），tooltip `Create`。`widgets::menu::menu_button_at` 改为接收调用方构建好的 `Button`，Create 用 `.caret()` 画箭头。常量在 `panels/project.rs`（`CREATE_BUTTON_*`、`CREATE_GLYPH_SIZE`、`CREATE_CARET_INSET`）。 |
| 2 | 搜索栏太靠左，放大镜和 `Search` 离中间太远 | Toolbar 高 **28 px**，搜索框高 **22 px**；搜索框宽上限 **380 px**，并在整条 toolbar 中**水平居中**（`toolbar_search_rect`）。窄面板时按左右镜像的 63 px 内缩收缩并保持居中；可用宽度 < **96 px** 时隐藏（避免放大镜/清除区固定内边距把查询区挤死），绝不盖住两侧控件或 chrome 线。搜索框、放大镜、清除按钮的绘制没有改，只改它坐在哪。 |
| 3 | Content 元素顶着头，和顶部栏没有间距 | 新增 `ProjectStyle::content_grid_top_pad`（默认 **8 px**，dark/light 与 RON 同步），`content()` 的 body 从 header 关闭线再往下缩 8 px 才开始 grid / list（空态同样）；这个间距在滚动区之外，滚动时固定。grid 自己的 `grid_pad` 仍只管左右。 |
| 4 | scope 选项挤，竖线分割、像按钮 | Content header 高 **26 px**；四个 scope 改为**分段按钮**：高 22 px、左右 padding 10 px、`background` 填充 + 1 px `search_border` 描边 + 3 px 圆角，选中 `selected_bg`、hover `control_hover`。相邻按钮之间布局为 5 px + 1 px × 16 px 竖线（`breadcrumb_separator`）+ 5 px = **11 px 间隔**；`Search:` 标签后留 9 px。整行约 350 px；当 Content 窄到放不下时（最低 160 px）自动折叠成一个 `Search: <当前 scope> ▾` 下拉菜单，四项仍可达、不会把 `Selected folder` 裁掉。`scope_tabs` 的 padding/inset/divider 常量与按实际字体宽度计算的折叠阈值在 `panels/project/content.rs`。 |

同步调整的 token（`ProjectStyle::dark` 与 `Preferences/Styles/ProjectStyle.ron` 的 dark/light）：
`toolbar_height 20 → 28`、`search_height 16 → 22`、`search_icon_size 12 → 14`、
`header_height 20 → 26`，并新增 `content_grid_top_pad: 8.0`。

**新增回归测试**（`panels/project.rs`，均针对用户可见结果或几何，不测实现细节）：

- `the_create_button_is_a_larger_bordered_menu_trigger_with_a_caret`：`+` 字形高度大于旧 12 px 字号、按钮面
  46 × 24 且有 1 px 描边、caret 是由多边形画在按钮内且在 `+` 右边。
- `the_toolbar_search_field_is_centred_and_bounded`：真实绘制出的搜索框宽 380、中心等于 toolbar 中心，
  placeholder 位于横向中间半区；1000 / 1600 px 宽度仍居中封顶，400 px 收缩不重叠且仍居中，200 / 120 px
  隐藏（低于 96 px 最小可用宽度）。
- `content_cells_start_below_the_header_with_breathing_room`：选中内容 cell 的顶边 = header 关闭线 +
  `content_grid_top_pad`（且 ≥ 7.5 px）。
- `the_search_scopes_are_segmented_buttons_with_vertical_dividers`：4 个 22 px 按钮面都有填充和 1 px 描边，
  相邻按钮间距 ≥ 9 px，其间恰好 3 条竖线且逐条位于相邻按钮之间。
- `a_narrow_content_pane_uses_a_current_scope_dropdown_instead_of_clipping_tabs`：把 Content 压到
  160 px 最小宽度，验证没有整行按钮被裁出；显示 `Search: In Assets ▾`，点开能选到 `Selected folder`，
  选择后触发文字变为 `Search: Selected folder`。

原有依赖旧 `toolbar = 20 + 1` / `header = 20` 的键盘坐标、行中心、面包屑与状态栏测试改为从 style 常量/
`toolbar_search_rect` 推导，避免下次改视觉尺寸又让「点错位置」的假失败。第二轮真机复验（dev build，
macOS 暗色）：`+ ▾` 按钮与 Create 菜单正常；搜索框居中；scope 按钮点击后 `In Library` → 1 result、
`Selected folder` → 0 results（其余 scope 的点击由回归测试覆盖）；切回根目录、点 `res`、缩放最左列表与
双击滑条复位均正常；4 张截图已用新构建刷新，并附一张工具栏/scope 的 2× 细节图（见
[screenshots/README.md](./screenshots/README.md)）。

---

## 8. 第三轮视觉修订（用户反馈，2026-12-22 傍晚）

第二轮真机看过之后，用户又提了 5 条：视觉上向 Unity/Tuanjie 的扁平分段工具栏靠拢，
并把 Audio 的类型搜索和 Mesh 对齐。逐条落点：

| # | 用户反馈 | 修订与落点 |
|---|---|---|
| 1 | 加号 icon 太小；加号和 arrow 的相对位置/大小不好看；做成 Unity/Tuanjie 样式 | Create 改为 **Unity/Tuanjie 的扁平工具栏菜单触发**，不再是带框按钮：42 × 28（占满 28 px toolbar 高，`TOOLBAR_EDGE_PAD=4`），无描边/无圆角，静止透明；**18 × 18 的粗加号**（2.5 px 两条矢量 bar）+ **5 px 间距** + **9 × 6 的实心小三角 caret** 组成一组在触发内水平/垂直居中。hover 用 `control_hover`、展开用 `selected_bg` 的满高分段填充；tooltip `Create`，仍是 `Role::Button` + `selected(open)` 的无障碍元素。`menu::menu_button_at_with` 让调用方接管 trigger 的绘制（弹层/开合 id 与 `menu_button_at` 共用 `show_popup`）。常量：`CREATE_BUTTON_WIDTH`、`CREATE_PLUS_SIZE`、`CREATE_PLUS_STROKE`、`CREATE_CARET_WIDTH`、`CREATE_CARET_HEIGHT`、`CREATE_GLYPH_GAP`。 |
| 2 | 有竖线分割就不要再加外边框；竖线要深色，像已有 Profiler Panel 的按钮 | Scope tab 改为 **Profiler 同款扁平分段**：满 26 px header 高（不再内缩 22）、零间距、无描边、无圆角；静止透明、hover `control_hover`、选中 `selected_bg`。相邻按钮间是 **满 26 px 高、1 px 宽的深色竖线**，用独立 token `ProjectStyle::scope_divider`（dark `#1F1F1F`，与 header `#2F2F2F` 的对比度和 Profiler 的 `#252525 / #353535` 一致；light `#6A6A6A`）——不是旧的浅灰 `breadcrumb_separator`，也不是 `separator`（在 header 上只有 4 级差，太淡）。`Search:` 与 All 之间留 8 px；`SCOPE_TAB_PAD=10`。窄内容宽度下的 `Search: <当前 scope> ▾` 下拉 fallback 保留，也随新样式变成扁平触发。 |
| 3 | 搜索栏再往右：放大镜和 `Search` 在中线稍右，搜索栏右边顶到最右侧 | 去掉 380 px 上限和「整体居中」。`toolbar_search_rect` 现在把**左缘固定在中线 + 16 px**（`SEARCH_CENTER_SHIFT`），**右缘贴到眼睛前那条 1 px chrome 竖线的左缘**（`eye.left - TOOLBAR_RULE_GAP - separator_width`），框宽 = 两者之间全部空间（800 px 测试 canvas 上为 416..765 = 349 px；本机 Project 面板约 1179 逻辑宽时约 540 px），框高仍 22 px。于是放大镜/placeholder 落在中线右侧约 27–46 px，右边一直顶到工具栏右端（眼睛前）。窄面板保持同一左锚点只会变短；可用宽度 < 96 px 时隐藏（< ~300 px 面板；`SEARCH_FIELD_MIN_WIDTH=96`），不会再出现 380 居中版。 |
| 4 | Content 网格元素间要有一定间隔 | 新增 `ProjectStyle::content_grid_column_gap: 8.0`（dark/light + RON 同步），`ContentGridStyle::column_gap` 投影。列 pitch / 行 pitch 保持 `icon+30` / `icon+4+16+8` 不变（图标与标签中心不动），但**绘制/命中/选中填充的 tile 面**变成：宽 `pitch - column_gap`（左右各 inset 4 px）、高 `pitch - row_gap`（只从底部扣 8 px）。默认 48 px 图标时 tile 面从旧 78 × 76 变成 **70 × 68**，横纵各留 **8 px gutter**；相邻选中/hover 填充不再连成一片，点击 gutter 算背景。list 模式仍是满行 20 px。 |
| 5 | `t: mesh` 能搜到 `.glb` 和 `.mesh`，`t: audio` 却只能搜到 `.audio`，要搜 `audio_source` 太复杂 | `FileType` 新增 **`search_aliases: &'static [&'static str]`**（用户向类型组名，只影响 `t:` 搜索，不改 label/icon）：`mesh_asset` 带 `["mesh"]`、`audio_source` 带 `["audio"]`，`type_matches` 在 id/label/extensions 之外也匹配 alias。于是 **`t:audio` 同时命中 `.audio` 资产与 `.ogg`/`.wav` 音频源**，和 `t:mesh` 命中 `.glb` + `.mesh` 的逻辑一致；`t:audio_source` / `t:mesh_asset` 仍可精确收窄，`-t:` 与逗号 OR 同样生效。真实项目：`t:audio` = 11 项（2 个 `.audio` + 9 个音频源），`t:mesh` = 8 项（4 个 `.glb` + 4 个 `.mesh`）。 |

Token 变动（`ProjectStyle::dark` 与 `Preferences/Styles/ProjectStyle.ron` dark/light 同步）：
新增 `scope_divider`（dark `#1F1F1F` / light `#6A6A6A`）、`content_grid_column_gap: 8.0`。
`content_grid_row_gap` 仍是 8.0，但上一轮它被含在 cell rect 里、看不出间隔；这一轮成为真正的
tile 间 gutter。`toolbar_height`、`search_height`、`header_height` 等尺寸不变。

**新增 / 重写的回归测试**：

- `the_create_button_is_unitys_flat_plus_and_caret_trigger`（project）：无 `+` 文字 run、无边框/框面；
  两条 bar 合成 18 × 18 加号且 ≥ 0.6 × toolbar 高；9 × 6 caret 在加号右侧 5 px、同一水平中线，
  glyph 组合居中；hover 的 `control_hover` 填满整个 42 × 28 分段。
- `the_search_scopes_are_flat_segments_with_dark_dividers`（project）：逐个 scope 选中验证选中填充
  满 26 px 高、无任何描边、静止无 boxed face、label 居中；3 条 `scope_divider` 竖线满高并贴齐两
  侧 face（零间距）；验证 divider 比 header 暗且不等于旧浅灰；hover 填充分段。
- `the_toolbar_search_field_starts_just_right_of_centre_and_reaches_the_eye_rule`（project）：左缘 =
  `center + 16`、右缘 = eye 前规则左缘、placeholder 在中线右 0–80 px；1000/1600 宽时仍同锚点
  且无 380 上限；400 宽仍右对齐，300 宽 99 px 仍显示，280/200/120 隐藏。
- `grid_cells_leave_a_gutter_between_neighbouring_tiles`（widgets）：相邻选中面横纵间距 = 8 px，
  gutter 上点击是背景点击、不命中任何 cell。
- `audio_and_mesh_families_share_user_facing_search_aliases`（core 单测）与
  `t_audio_covers_audio_assets_and_audio_sources_like_t_mesh_covers_glb_and_mesh`（core 集成）：
  `t:audio` / `t:Audio` 覆盖 `.audio` + `.ogg` + `.wav`；`t:mesh` 覆盖 `.glb` + `.mesh`；
  `t:audio_source` / `t:mesh_asset` / `-t:audio_source` / `t:audio,mesh` 都按同一别名语义。

**真机复验**（最终 dev 构建，macOS 暗色，1512 × 889 逻辑窗口）：新 Create 菜单可点开（Folder /
Document ▸ Markdown）；`t: audio` → 11 results（图标混合显示 2 个 `.audio` 滑杆图标 + 9 个音源
音符图标）；Cmd+A 全选 11 项，蓝色 tile 填充之间有清楚的 8 px 横纵间隔；`t: mesh` → 8 results
（4 个 `.glb` 立方图标 + 4 个 `.mesh` 网格图标）；In Library / Selected folder / In Assets 点击切换
正常；`res / audios` 下 `t: Material` + Selected folder → `No results`、`0 results`；缩放滑条
最左列表与双击复位 48 正常。截图（6 张状态图 + 1 张 2× 细节图）已全部用该构建重截，见
[screenshots/README.md](./screenshots/README.md)。测试结果：core 220、widgets 253、
component 348 + 7 + 11、app bins 180（2 ignored）；`cargo check --workspace --all-targets` 通过。

---

## 9. 第四轮：Content 拖拽与 TOML 类型（用户反馈，2026-12-22 晚）

用户提了两条：

1. **Project Content 里的元素现在还不能拖拽，要像 Project Tree 那样可以拖拽。**
2. **Tree 里 `.toml` 的文件名不显示 `.toml`，Content 却显示；应该和 Tree 一致；`.toml` 也没有
   专属图标——老引擎有，没有就做一个。**

### 9.1 Content 拖拽（与 Tree 同语义，跨栏双向）

- **widget 契约**：`ContentGridOutput` 增加 `drag_started / dragging / drop_target /
  drag_stopped`，`ContentGrid` 增加 `highlight(id)` 与 `drag_active(bool)`；
  `ContentGridStyle` 增加 `drop_fill` / `drop_stroke`（dark/light 与 `TreeStyle` 相同，由面板既有
  `ProjectStyle::drop_*` 投影，**不新增 RON token**）。`TreeView` / `TreeOutput` 同步增加
  `drag_active(bool)`：它不拥有会话时也报告指针下的 `drop_target`，并允许在指针位于本栏时自滚动。
  - 内容 cell 从 `Sense::CLICK` 改成 `Sense::CLICK | Sense::DRAG`（不是 `click_and_drag()`：后者
    带 `FOCUSABLE`，会让 Tab 落到 cell 0，原有 `tab_leaves_the_grid_instead_of_focusing_a_cell`
    因此失败）；只认主键拖动；会话存 egui memory
    （源项被自滚动移出可见区后松手仍结束）；松手以 `pointer.primary_down()` 为准，丢了 release
    事件也不会永远悬着；拖拽不报 `clicked`，单击/双击/右键/rename 的行为不变。
  - 落点报告用 `response.contains_pointer()`（拖拽中 `hovered()` 为 false），含拖动源自身；
    空白处 `None`。`drag_active(true)` 时本 grid 仍报告落点并自滚动，但
    `drag_started / dragging / drag_stopped` 只描述自己的会话。
  - 自滚动沿用 tree 的 `drag_scroll`（上下 30 px 带、深度平方、最慢/最快 260 px/s、拖拽中
    翻译并 consume 滚轮、`request_repaint`），并**加了水平保护**：指针 x 必须在本栏自己的
    rect 内（Content 传 `grid_rect`、Tree 传 `tree_rect`；**不是** `ui.clip_rect()`——竖直
    ScrollArea 的 clip x 会继承整块 Project 面板，横跨两栏，用它当 guard 等于没加）。两栏都
    只用同一个 pointer，若不加保护，跨栏拖动时两栏会一起滚。
- **面板**（`panels/project.rs`）：
  - `DragMove` 增加 `target_surface: Tree | Content`；`drag_actions` 移到左右两栏都画完之后统一
    处理：任一栏的 `drag_started` 都建立同一个 payload；每帧按两栏的 `drop_target` 解析目标；
    任一栏的 `drag_stopped` 结束手势。
  - 目标规则：**Content cell 只认文件夹本身**（`content_drop_directory`；指向文件不算——目录视图
    下那个「父目录」就是所有源项已经在的目录；搜索结果里也不让文件变成父目录的意外落点）。
    **Tree 行沿用 `drop_directory`**（指针所在行的最近祖先文件夹 + 可见子树区域框）。两者校验
    收口到 `drop_into_folder`：拒绝源自身/自身子树（`is_under` 含自身）、所有 sources 已在目标
    目录（no-op）；同名冲突 → 既有 `Cannot Move` 弹窗，不发 reducer；否则一条 `MoveRequested`。
  - Payload：按下的项若在选区中 → 整个 top-level 选区（`top_level_paths`；子项被父项包含时只留
    父项）；否则仅该项。幽灵复用 `drag_ghost`：单项是 stem（与行/格一致），多选是 `N items`。
  - 高亮只在 `target_surface` 那一栏画：Tree 用 `highlight` + `highlight_region`（行 + 子树框），
    Content 用 `highlight`（tile 圆角面）；一个目标即使同时是可见树行，也不会两栏双亮。
  - 方向对称：**Content → Content 文件夹 / Content → Tree 文件夹行 / Tree 行 → Content 文件夹**
    都走同一条路径。搜索结果的平铺列表同样支持（文件夹结果可作为落点，自嵌套仍拒绝）。
  - **取消与会丢的 release**：Escape 取消进行中的拖拽（Content 或 Tree）——面板立刻丢弃 payload
    （幽灵消失、不改选区、不同时清搜索），widget 自己持有的会话在松手/下次绘制时结束，因此松手
    不会再发 `MoveRequested`。如果按钮已松开但本帧没有任何 widget 报告 `drag_stopped`（例如
    拖拽中列表变空、不画 grid 了），`drag_actions` 直接按 `pointer.primary_down()==false` 丢弃
    payload，防止幽灵在列表回来后复活或产生陈旧移动。
  - **混合选区**：搜索平铺时可能同时选中「target 的直接子项」和别处的条目。落点过滤后、冲突
    检查前会先剔除 `parent == target` 的源（它们原地不动），其余仍移动；reducer 的
    `move_requested` 同样先剔除再查重，避免 target 的子项与自己同名而把整次移动挡成
    `Cannot Move`。
- **回归测试**：
  - widgets（`content_grid.rs`）：`a_cell_drag_reports_start_progress_and_drop_target`、
    `the_dragged_cell_is_also_a_drop_target`、`a_secondary_button_drag_does_not_start_a_cell_drag`、
    `a_drag_over_empty_space_has_no_drop_target`、
    `a_highlighted_cell_paints_the_drop_target_fill_and_outline`、
    `an_external_drag_reports_a_drop_target_without_owning_the_session`、
    `list_rows_drag_with_the_same_lifecycle`、
    `a_drag_finishes_after_auto_scrolling_hides_its_source_cell`、
    `an_external_drag_auto_scrolls_only_inside_the_grids_columns`、
    `the_wheel_scrolls_the_grid_while_a_cell_drag_is_held`（外加原有 20+ 条 content_grid 测试全绿）；
    tree 侧新增 `an_external_drag_reports_the_row_under_the_pointer` 与
    `an_external_drag_auto_scrolls_only_inside_the_trees_columns`。
  - component（`panels/project.rs`）：
    `dragging_a_content_cell_onto_a_folder_cell_asks_to_move_it`、
    `dragging_a_content_list_row_onto_a_folder_row_asks_to_move_it`、
    `dragging_a_content_item_onto_a_tree_folder_asks_to_move_it`、
    `dragging_a_tree_row_onto_a_content_folder_asks_to_move_it`、
    `the_content_drag_paints_its_ghost_and_tile_highlight`（多选幽灵 `2 items` + 只有目标 tile
    有 wash/outline + 松手两条路径都移动）、`a_content_move_onto_a_taken_name_is_blocked_with_a_dialog`、
    `a_search_result_drag_rejects_a_folder_into_its_own_subtree`、
    `a_content_file_is_not_a_drop_target`、`escape_cancels_a_content_drag_without_moving`、
    `escape_cancels_a_tree_drag_without_moving`、
    `a_drag_whose_content_list_disappears_does_not_move_on_release`、
    `a_mixed_content_selection_skips_entries_already_in_the_target`；project 测试共 103 条
    （含原有 tree 拖拽）全绿。core 侧新增 `a_mixed_move_skips_entries_already_in_the_target` 与
    `t_toml_matches_the_new_family_and_not_its_neighbours`。

### 9.2 `.toml` 家族、专属图标与名称对齐

- **类型**：`core::project::file_type` 的 `BUILTIN_TYPES` 新增
  `FileType { id: "toml", label: "toml", extensions: ["toml"], search_aliases: [], icon: "toml.png",
  companion: false, thumbnail: false, delete_confirm: true, open: Sniffed(Ask) }`。因此 `t:toml` /
  `-t:toml` 自动可用；仍然**没有** Create 菜单条目（创建入口维持 Folder / Document ▸ Markdown）。
  表驱动的消费者也随之生效：`Edit ▸ External Launchers` 的家族表自动多出一行 `Toml`（`.toml`，
  Sniffed/Ask 默认策略），其「每个非伴生 FileType 一行」规格不需要改代码。
- **图标**：`Preferences/Textures/project/types/toml.png` 与 `…/light/toml.png`（64×64 RGBA），
  来自**旧引擎** `Preferences/Textures/toml_icon.png`（2048²，灰页 `#7F7F7F` + 白齿轮 + 透明
  圆角/右上折角；旧 `GlobalStyles.toml` 的 `[project_node_icons] toml` 在用）。旧图 RGB 是预乘
  alpha，直接 Pillow RGBA resize 会在页边留暗边，所以先在预乘空间做 Lanczos 再解预乘；没有
  重画/裁切。dark/light 用同一张（旧引擎只有一张）。provenance、可重跑命令与「extract 脚本不
  生成/不覆盖」都写进了 [Preferences/Textures/project/README.md](../../../Preferences/Textures/project/README.md)。
- **名称**：删除「Content 未注册文件保留完整文件名」的特例，`rows::content_item` 不再按是否
  注册分支：**所有文件** `label = stem`、`suffix = 原扩展名`（仅列表模式显示），与 Tree 逐字
  一致。`rename_edit` / `edit_actions` 同步：文件编辑 stem、提交时补回原扩展名（不再有
  `edits_full_name` 分支）。于是 `Cargo.toml` 与 `Cargo.lock` 在 Tree 和 Content 都显示
  `Cargo`（`Cargo.toml` 用齿轮页图标；`Cargo.lock` 用通用 file 图标），列表里分别是
  `Cargo  toml` / `Cargo  lock`——与 Tree 完全一致，不再为了消歧保留 `.toml` 全名。
- **测试**：core `toml_files_are_a_first_class_family_with_their_old_engine_icon`；
  component `content_cells_follow_the_trees_stem_and_suffix_naming`（TOML 用 `types/toml.png`、
  stem=`Cargo`、suffix=`toml`；`Cargo.lock` 同样 stem + `lock`，通用图标）、
  `content_grid_renames_files_by_their_stem_and_keeps_the_extension`（Content 编辑 `Cargo`，
  提交补回 `.toml`）。

### 9.3 真机复验（2026-12-22 晚，dev build，macOS 暗色）

在重新构建的 dev 上（新启动的 1736×960 CUA 截图窗口，Project 面板裁 `(0, 486)` 1356×474）用
CUA 真实鼠标手势（按住 → 移动 → 松开）和临时 `res/_smoke/`、`res/a-tree-src/` fixture 验证：

- **Content → Content 文件夹**：`res/_smoke/move.toml`（`move` tile）拖到 `dest` 文件夹。按住时
  截图见 ghost（齿轮图标 + `move`）+ `dest` tile 的 `drop_fill` / `drop_stroke` 高亮；松手后
  文件实际落到 `res/_smoke/dest/move.toml`，Content 随扫描 focus 进入 `dest`。
- **Content → Tree 文件夹**：`res/_smoke/tree-move.toml` 拖到左树 `res` 行 → 文件实际落到
  `res/tree-move.toml`，活动目录变为 `res`、移动项被选中；随后 `move` 从 `dest` 拖到同一
  `res` 行（按住时 ghost + `res` 行的 wash / `highlight_region` 整棵子树框截图）也成功落到
  `res/move.toml`。
- **Tree → Content 文件夹**：左树 `res/a-tree-src` 拖到 Content 的 `dest` tile → 文件夹实际
  落到 `res/_smoke/dest/a-tree-src`；活动目录为 `res/_smoke/dest`，Content 同时显示
  `a-tree-src` 与之前放入的 `move` 两个 tile。
- **TOML**：根 Content 网格里 `Cargo.toml` 是 stem `Cargo` + 齿轮页图标，`Cargo.lock` 是
  stem `Cargo` + 通用 file 图标（与左树 suffix `toml` / `lock` 一致）；`deny.toml`、
  `rust-toolchain.toml` 同样用齿轮页图标。根列表滚到底可见 `Cargo lock` / `Cargo toml`
  后缀列；`p:Preferences/Styles/Inspectors t:toml` 命中 9 个 TOML 文件（Audio、Code、
  Document、Font、Material、Mesh、Shader、Texture、TomlTable），全部显示 stem + 齿轮页图标。
- fixture 已全部删除（`res/_smoke`、`res/a-tree-src`、`res/tree-move.toml` 等），`git status`
  无残留；验证用第二个实例已关闭，未触碰此前已开着的窗口。

截图见 [screenshots/README.md](./screenshots/README.md)「第四轮」：
`content-drag-mid.png`、`content-drag-to-tree-mid.png`、`content-drag-to-tree.png`、
`content-drag-after.png`、`content-toml-root.png`、`content-toml-list.png`、
`search-type-toml.png`。

最终测试计数：core **223**、widgets **266**、component **360 + 7 + 11**、app bins **180**
（2 ignored）；`cargo check --workspace --all-targets` 通过；所有改动 Rust 文件
`rustfmt --edition 2024 --check` 通过。全量 component 并行跑时暴露出既有 profiler probe
`timeline_blocks_are_named_and_coloured_by_category` 的 flake：1 ms 的 scope 在其他测试并行
拉长帧时会窄于 34 px 标签阈值，且测试线程 lane 可能被其他测试的线程挤出可见区。按同一文件既有
fixture 的做法补了 `register_test_thread_lane` 并把两个 scope 从 1 ms 改成 10 ms（只改测试
fixture，不改产品代码/断言）；随后连跑 25 次全量 component 全绿。
