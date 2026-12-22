# ProjectPanel Content / Toolbar / 搜索——真机截图

2026-12-22 用 `cargo build -p kairos_editor_app --bin kairos_editor_app` 的最终 dev 构建在本机
运行（macOS，暗色皮肤，1512×889 逻辑窗口），经 CUA 窗口截图（1708×1004）后裁出 Project
面板区域（原点 `(0, 529)`，尺寸 1332×475）。对应契约：
[content-toolbar.md](../content-toolbar.md)。以下 6 张状态图均为**第三轮视觉修订后**（§8：
Unity/Tuanjie 扁平 `+ ▾`、右置搜索栏、Profiler 式扁平 scope 分段 + 深色竖线、网格 8 px gutter、
`t:audio` 别名）重新构建并重新截取的画面；另附 1 张局部 2× 放大。**第四轮（§9：Content
拖拽 + TOML 类型）新增 7 张**，见文末「第四轮」——前 7 张未受本轮影响，文件未动。

> **截图比例**：CUA 窗口截图 1708×1004，相对 1512×889 的逻辑窗口约为 **1.13×**；Project 面板
> 宽 1332 px ≈ 1179 逻辑 px。图中 1 逻辑 px ≈ 1.13 px，所以 scope 分段约 29 px 高（逻辑 26）、
> toolbar 约 32 px（逻辑 28）、搜索框约 25 px 高（逻辑 22；在该窗口宽约 540 逻辑 px）、
> 网格 tile 面约 79×77 px（逻辑 70×68，48 px 图标；整格 pitch 78×76，tile 间 gutter 8）。
> 下文尺寸均为**逻辑像素**。

| 截图 | 展示了什么 |
|---|---|
| ![搜索 t: Material 在 In Assets](search-type-filter.png) | Toolbar：左端 **Unity/Tuanjie 扁平 `+ ▾`**（无边框；18 px 粗加号 + 9×6 caret，5 px 间距）；搜索框左缘在 toolbar 中线右 16 px、右缘贴到眼睛前的 1 px 深色竖线，放大镜与 `Search` 在中线稍右；Content header 是 `Search:` + 4 个**无边框满高分段**（选中 `In Assets` 蓝底，静止透明，3 条满高深色 `scope_divider` 竖线）；`t: Material`（冒号后带空格）命中 17 个材质；网格第一行与 header 留 8 px，tile 间横纵各 8 px gutter；状态栏左侧 `17 results`、右侧 `KairosEngine` + 缩放滑条 |
| ![内容列表模式](content-list.png) | 双击 `res` 进入文件夹（面包屑 `KairosEngine / res`，底部路径 `KairosEngine/res`）；缩放滑条点最左后 Content 变成每行一项的列表（18 px 图标 + 名称，无网格）；列表第一行同样与 header 保持 8 px 间距；状态 `5 items` |
| ![In Library 范围](search-scope-library.png) | `Suzanne` + `In Library`：命中 Library 内的 Suzanne（1 result）；`In Library` 为满高蓝色选中分段，其余分段透明、3 条深色竖线仍可见；左树不过滤 |
| ![Selected folder 范围](search-scope-selected-folder.png) | 在 `res/audios` 中搜 `t: Material` 并点 `Selected folder`：范围是该活动目录，显示 `No results` 空态与 `0 results`；状态栏右侧为 `KairosEngine/res/audios` |
| ![t: audio 命中音频资产与音源](search-type-audio.png) | **Audio 类型搜索一致性**：`t: audio`（In Assets）命中 **11** 项——2 个 `.audio` 资产（`blip` / `pad`，滑杆图标）+ 9 个 `.ogg`/`.wav` 音频源（音符图标）。用户不用知道 `audio_source`；`t: audio_source` 仍能只选源文件 |
| ![网格 tile 间隔（11 项全选）](content-grid-gap.png) | 同一 `t: audio` 结果下在网格里 `Cmd+A` 全选 11 项：每个选中 tile 的蓝底彼此分开，横向/纵向都有 **8 px gutter**（tile 面 70×68，pitch 78×76）；状态栏 `11 results` / `11 selected` |
| ![Toolbar 与 scope 细节 2×](toolbar-scope-detail.png) | 上述 `search-type-filter.png` 顶部区域的 2× 放大：左端扁平 `+ ▾`（18 px 加号 + 9×6 caret + 无边框），搜索框左缘在中线右 16 px 且右缘顶到眼睛前竖线，4 个满高 scope 分段 + 3 条深色竖线（`#1F1F1F`，选中 `In Assets`），header 与网格首行的 8 px 间距 |

其他真机验证（未单独截图）：`t: mesh` → **8 results**（4 个 `.glb` 立方图标 + 4 个 `.mesh` 网格
图标），与 `t: audio` 的组名行为对齐；`t: audio_source` / `t: mesh_asset` 精确收窄；`t: Mesh` /
`t: Audio` 大小写；In Library / Selected folder / In Assets 按钮点击；`Cmd/Ctrl+F` 聚焦搜索框、
`Esc` 两步；`+` Create 菜单打开（Folder / Document ▸ Markdown）；缩放滑条最左列表 / 双击复位 48。

最终构建复验（2026-12-22 傍晚）：新 `t: audio` 11 项与全选后的 8 px tile 间距、`t: mesh` 8 项、
搜索栏 / 扁平 scope 点击、`res/audios` 下 Selected folder 空态、Create 菜单、滑条列表与复位均
正常。所有截图来自这次最终构建。

---

## 第四轮（2026-12-22 晚）：Content 拖拽与 TOML 类型

第四轮用同一命令重新构建（dev build），在新启动的窗口上验证：CUA 窗口截图 1736×960，裁出
Project 面板 `(0, 486)` 起 1356×474。下面 7 张为第四轮新增。**拖拽截图是 CUA 真实鼠标手势**
（系统指针按住 → 移动 → 松开）在临时 `res/_smoke/`、`res/a-tree-src/` fixture 上抓拍；验证后
fixture 已全部删除，仓库无残留。

| 截图 | 展示了什么 |
|---|---|
| ![Content 内拖拽中：幽灵与目标 tile 高亮](content-drag-mid.png) | `res/_smoke` 里按住 `move`（TOML，齿轮页图标）拖向 `dest` 文件夹：**拖拽幽灵**（指针旁的小卡片：图标 + `move`）与 **`dest` tile 的落点高亮**（`drop_fill` + 1 px `drop_stroke` 圆角外框）同时出现；松手后文件落到 `res/_smoke/dest/move.toml`（磁盘已核对） |
| ![Content 拖到 Tree：幽灵与文件夹区域框](content-drag-to-tree-mid.png) | 同一个 `move` 从 Content 拖到左树的 `res` 行上方：指针旁仍是 `move` 幽灵；`res` 行是落点高亮，并用 `highlight_region` 框出它当前展开的整棵可见子树（`_smoke` / `dest` / `move` / `audios` …）；松手后文件到 `res/move.toml`，active 目录随扫描 focus 落到 `res` |
| ![Content → Tree 拖拽完成](content-drag-to-tree.png) | 另一个临时文件 `tree-move.toml` 从 `res/_smoke` 拖到左树 `res` 行后：活动目录变为 `res`（面包屑 `KairosEngine / res`），移动后的 `tree-move`（齿轮图标）被选中并出现在 Content 列表末尾；底栏路径 `KairosEngine/res/tree-move.toml` |
| ![Tree → Content 拖拽完成](content-drag-after.png) | 左树文件夹 `a-tree-src` 拖到 Content 的 `dest` 文件夹后：活动目录是 `res/_smoke/dest`，Content 显示已放入的 `a-tree-src` 文件夹与先前放入的 `move`（TOML）两个 tile；左树选中 `a-tree-src`，状态栏 `KairosEngine/res/_smoke/dest/a-tree-src`，底部 `2 items` |
| ![根目录网格里的 TOML 图标与同名区分](content-toml-root.png) | 项目根 Content 网格：`Cargo` **通用 file 图标** = `Cargo.lock`；`Cargo` **齿轮页图标** = `Cargo.toml`；`deny` 与 `rust-toolchain` 也是齿轮页图标。**同一张图底部的左树**也滚到了 `AGENTS  md` / `Cargo  lock` / `Cargo  toml` 三行：Tree 和 Content 的 stem 都叫 `Cargo`，后缀列给出 `lock` / `toml`，网格靠图标区分；旧问题里 Content 显示 `.toml` 的情况没有了（见下一张） |
| ![根目录列表里的 Cargo / TOML 后缀](content-toml-list.png) | 根目录缩到最左的列表模式（滚到底）：`AGENTS  md`、`Cargo  lock`（通用页图标）、`Cargo  toml`（齿轮页图标）、`CONTEXT-MAP  md`、`deny  toml`、`rust-toolchain  toml`、`Library`；右侧 suffix 列完整可见（与上一张左树的 `md / lock / toml` 同一规则），`Cargo` 两项靠图标 + 后缀区分（35 items；该图左树未滚到文件行） |
| ![t:toml 搜索与专属图标](search-type-toml.png) | `p:Preferences/Styles/Inspectors t:toml`（In Assets）→ **9 results**：Audio、Code、Document、Font、Material、Mesh、Shader、Texture、TomlTable 全部用 `toml.png` 齿轮页图标、只显示 stem；`t:toml` 随新家族自动可用，面板底栏 `9 results`、状态 `KairosEngine/res` |

第四轮真机复验记录（2026-12-22 晚）：CUA 真实拖拽验证了 **Content → Content 文件夹**（`move` →
`dest`）、**Content → Tree 文件夹**（`tree-move`/`move` → `res`）、**Tree → Content 文件夹**
（`a-tree-src` → `dest`）三个方向，落盘结果均用 shell 核对；拖拽中的幽灵、Content tile 高亮和
Tree 行 + 子区域框由 `content-drag-mid.png` / `content-drag-to-tree-mid.png` 记录。README 的
`content-drag-after.png` / `content-drag-to-tree.png` 是松手并等 watcher 重扫后的最终状态。
TOML：根目录 `Cargo.toml` / `Cargo.lock` 同名时靠齿轮 vs 通用页图标区分，列表 suffix 与 Tree
对齐；`p:Preferences/Styles/Inspectors t:toml` 9 项、`t:toml` 搜索可用；旧的 7 张（第三轮）
截图无需变动。测试结果：core 223、widgets 266、component 360 + 7 + 11、app bins 180
（2 ignored）；`cargo check --workspace --all-targets` 通过。
