# ProjectPanel Content / Toolbar / 搜索——真机截图

2026-12-22 用 `cargo build -p kairos_editor_app --bin kairos_editor_app` 的最终 dev 构建在本机
运行（macOS，暗色皮肤，1512×889 逻辑窗口），经 CUA 窗口截图（1708×1004）后裁出 Project
面板区域（原点 `(0, 529)`，尺寸 1332×475）。对应契约：
[content-toolbar.md](../content-toolbar.md)。以下 6 张状态图均为**第三轮视觉修订后**（§8：
Unity/Tuanjie 扁平 `+ ▾`、右置搜索栏、Profiler 式扁平 scope 分段 + 深色竖线、网格 8 px gutter、
`t:audio` 别名）重新构建并重新截取的画面；另附 1 张局部 2× 放大。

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
