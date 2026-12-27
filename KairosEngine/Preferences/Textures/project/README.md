# Preferences/Textures/project/

Project 面板（`kairos_editor_component/src/panels/project`）左树的行图标。

| 文件 | 用途 | 来源（Tuanjie 2022.3 编辑器资源包） |
|---|---|---|
| `folder.png` | 收起/叶子文件夹 | `d_Folder Icon`（dark skin） |
| `folder_open.png` | 展开的文件夹 | `d_FolderOpened Icon`（dark skin） |
| `file.png` | 文件（未注册类型的回退图标；按类型图标见下节） | `d_DefaultAsset Icon`（dark skin） |
| `eye_open.png` | 工具栏「隐藏文件」开：隐藏项显示 | `d_scenevis_visible@2x`（dark skin） |
| `eye_crossed.png` | 工具栏「隐藏文件」关：dot 文件/`.meta` 被过滤 | `d_scenevis_hidden@2x`（dark skin） |
| `asset_libraries_on.png` | 工具栏「Asset Libraries」搜索开关开：三本书+书架 | 项目原创，`scripts/generate_project_toolbar_icons.py` 绘制 |
| `asset_libraries_off.png` | 工具栏「Asset Libraries」搜索开关关：书架加斜杠（与 `eye_crossed.png` 同款斜杠） | 项目原创，`scripts/generate_project_toolbar_icons.py` 绘制 |
| `light/*.png` | 上面六张的 light skin 版（`asset_libraries` 为项目原创） | `Folder Icon` / `FolderOpened Icon` / `DefaultAsset Icon` / `scenevis_visible@2x` / `scenevis_hidden@2x` |

眼睛开态的编辑器原图比叉眼淡约三成，而「隐藏文件」开着时按钮段会点亮相隔的激活底色：原图在
这个状态下会退到背景后面。因此两张 `eye_open.png` 的 alpha 统一乘 1.45，RGB 统一成该皮肤的
满强度墨色（dark 白、light 黑）。上面的提取脚本已包含这一步，重跑仍得到同一份对比度；
`eye_crossed.png` 保持原图不动。

展开/收起三角不在这里：它由 `kairos_editor_widgets::tree` 按 `TreeStyle` 直接绘制（矢量、跟 DPI 走），
不占纹理。

`asset_libraries_on.png` / `asset_libraries_off.png` 及 `light/` 版是项目原创的 32×32 RGBA
工具栏图标：三本书（两本竖放、一本向右斜靠）立在书架上；off 版按 `eye_crossed.png` 的
方式加一条带留白的斜杠。dark 版 on/off 白墨峰值 alpha 130/115、light 版黑墨峰值 alpha
107/99，与 hidden eye 的 on/off（129/115、107/99）对齐，16 px 显示时是同一个视觉重量。
修改 `scripts/generate_project_toolbar_icons.py` 的几何后从仓库根重新生成：

```sh
python scripts/generate_project_toolbar_icons.py
```

## 按类型的行图标（M3 / T16）

M2 的 5 张是通用行图标；M3 起文件行按扩展名分成家族，各用一张自己的图标
（`kairos_editor_core/src/project/file_type.rs` 的 `FileType::icon` 指向它们）。
除 `script` 与 `toml` 外的 9 个家族取自本机 **Tuanjie 2022.3.62t6** 的编辑器资源包（9 个家族 dark + light 实测都有），
Lanczos 缩到 64×64，dark 落在 `types/`、light 落在 `types/light/`；`script` 是项目原创、`toml` 沿用旧引擎的
图标（见下）：

| 家族 | 落点（light 版在同级 `light/`） | dark 源名 | light 源名 |
|---|---|---|---|
| texture | `types/texture.png` | `d_Texture Icon` | `Texture Icon` |
| model | `types/model.png` | `d_PrefabModel Icon` | `PrefabModel Icon` |
| material | `types/material.png` | `d_Material Icon` | `Material Icon` |
| audio | `types/audio.png` | `d_AudioMixerController Icon` | `AudioMixerController Icon` |
| audio_source | `types/audio_source.png` | `d_AudioClip Icon` | `AudioClip Icon` |
| shader | `types/shader.png` | `d_Shader Icon` | `Shader Icon` |
| script | `types/script.png` | 项目原创（页面轮廓取自 `d_cs Script Icon`，见下） | 项目原创（页面轮廓取自 `cs Script Icon`，见下） |
| document | `types/document.png` | `d_TextAsset Icon` | `TextAsset Icon` |
| font | `types/font.png` | `d_Font Icon` | `Font Icon` |
| toml | `types/toml.png` | 旧引擎 `Preferences/Textures/toml_icon.png`（见下） | 同一张（旧引擎只有一张） |

- **原生 Mesh 资产**（`FileType` id `mesh_asset`，后缀 `.mesh`）另用
  `types/mesh_asset.png` / `types/light/mesh_asset.png`，来源是 Tuanjie 资源包的
  `d_Mesh Icon` / `Mesh Icon`——Mesh 资源自己的图标，不是 `.glb` 的
  `d_PrefabModel Icon`（那个图标继续留给 `.glb` 源文件行）。
- **音频资产文件与音频源文件**（`FileType` id `audio` / `audio_source`）用不同的图标：
  `.audio` 是 `types/audio.png` / `types/light/audio.png`，来源
  `d_AudioMixerController Icon` / `AudioMixerController Icon`（滑杆，表示它的播放设置）；
  `.ogg` / `.wav` 是 `types/audio_source.png` / `types/light/audio_source.png`，来源
  `d_AudioClip Icon` / `AudioClip Icon`（音符）。两者不是同一个文件家族，不能共用图标。
- **dark 源名带 `d_` 前缀，light 版就是去掉前缀的同一名字**，9 个取自资源包的家族全部对得上；
  这是编辑器资源包的命名规律，不是本项目另起的名字。`script` 与 `toml` 不取自资源包（见下）。
- `document` 用 `d_TextAsset Icon`：`.md`/`.txt`/`.json` 在 Unity 里就是 TextAsset，
  资源包里没有 `d_Document Icon`。`model` 用 `d_PrefabModel Icon`（Project 窗口显示的
  模型图标），`d_Mesh Icon` 是 Inspector 用的另一个。
- 当前主题钉死 Dark（`kairos_editor_app/src/app.rs`），**light 版本先提交、暂未消费**，
  换主题时不用再抽。
- 重新生成用同一个脚本，一次写出通用行图标 + 其余 9 个 Tuanjie 类型家族图标（`script` / `toml` 不重生成）：

```sh
python scripts/extract_tuanjie_icons.py --editor "D:/UnityInstalls/2022.3.62t6"
```

依赖安装与 bundle 位置见文末「重新生成」。

### script：项目原创的 Rust 图标

`types/script.png` / `types/light/script.png` 对应 Rust（`.rs`）家族，是项目原创美术：
**页面轮廓与皮肤沿用原 C# 脚本图标**（dark 浅灰页、light 白页 + 灰边；页面像素与原图
Lanczos 到 64 的结果一致），只把页内的斜体 `#` 换成**同角度的斜体几何 `R`**（比 `#` 略小）。R 的颜色**沿用原 C# `#` 的绿**：
dark `#276A2A`（`rgb(39, 106, 42)`）、light `#2E7D32`（`rgb(46, 125, 50)`）——即 Unity/Tuanjie
脚本图标自己的绿，不再用 Rust 品牌橙。

绘制方式与光学参数：页面取自 Tuanjie 256×256 源图；R 在 **1024×1024** 上绘制后 Lanczos
降到 64×64（不直接画 64）。R 与 `#` 一样倾斜 **8.3°（右上→左下，和原 `#` 同向）**；按 256 源图标尺，R 字形高 120
（= 30.0 px@64）、宽 108（= 27 px@64，含斜体位移）、笔画 24（= 6.0 px@64）；64 px 下
字形外框中心 (31.0, 32.5)，原 `#` 为 (30.5, 33.0)——比 `#` 矮约 14%，视觉上更收敛。
R 墨迹面积约为 `#` 的 0.92×；18 px 行内仍可辨认（dark/light 两种皮肤都按 18 px 显示检查过）。

对比度（WCAG 2.x，以页面底色的相对亮度计）：绿对 dark 页 `#F0F0F0` = **5.79:1**，
对 light 页 `#FFFFFF` = **5.13:1**；均高于图形对象 3:1 的下限，也高于正文文本 4.5:1。

**重跑注意**：`scripts/extract_tuanjie_icons.py` 已删除 `d_cs Script Icon` /
`cs Script Icon` 两条，重跑**不会覆盖**这两张 PNG；它们没有自动生成来源，改图请直接替换文件。

### toml：沿用旧引擎的页面 + 齿轮图标

`types/toml.png` / `types/light/toml.png` 对应 TOML 家族（`.toml`），不是 Tuanjie 资源包里的图，而是
**沿用旧引擎的 `Preferences/Textures/toml_icon.png`**（旧 `Preferences/Styles/GlobalStyles.toml` 的
`[project_node_icons] toml` 一直在用）：灰色页面（`#7F7F7F`，透明圆角 + 右上折角）上叠一枚白色齿轮，
源图 2048×2048 RGBA（16-bit PNG）。旧引擎只有这一张、没有 dark/light 之分，所以新面板两个皮肤都用
它缩出的同一张图，两张 PNG 逐字节相同。

- 尺寸：由 2048² **Lanczos 缩到 64×64 RGBA**（与其余类型图标一致；不能直接引用 2048² 原图，见下节）。
  圆角/折角轮廓与透明边保留，没有裁切或重画。
- **预乘 alpha**：旧图的 RGB 是预乘的（透明边缘 `RGB = alpha / 255 × 127`），而新面板的 `egui_extras`
  按 `from_rgba_unmultiplied` 读 PNG。若直接对 RGBA 做 `Image.resize`，Pillow 会再乘一次 alpha，边缘会
  留下一圈暗边；因此先在预乘空间分别对 RGB / alpha 做 Lanczos 下采样，再解预乘，输出与其余类型图标
  一样的直通 alpha。64 px 下齿轮与页面圆角清楚，18 px 行内仍可辨认。
- **重跑注意**：`scripts/extract_tuanjie_icons.py` 的 `ICONS` 没有 toml 条目，重跑**不会生成也不会覆盖**
  这两张 PNG；改图请直接替换文件。需要重生成时在仓库根目录跑（依赖 Pillow + numpy）：

```sh
python3 - <<'PY'
from PIL import Image
import numpy as np

# 旧图 RGB 是预乘 alpha（边缘 RGB = alpha/255 × 页灰 127）：在预乘空间 Lanczos 缩到 64² 后再解预乘。
src = np.asarray(Image.open("Preferences/Textures/toml_icon.png").convert("RGBA")).astype(np.float32)

def lanczos(channel):
    return np.asarray(
        Image.fromarray(channel, mode="F").resize((64, 64), Image.Resampling.LANCZOS),
        dtype=np.float32,
    )

r, g, b, a = (lanczos(src[..., i]) for i in range(4))
alpha = np.clip(a + 0.5, 0, 255).astype(np.uint8)
mask = alpha > 0
rgb = np.zeros((64, 64, 3), np.float32)
for i, ch in enumerate((r, g, b)):
    rgb[..., i][mask] = np.clip(ch[mask] * 255.0 / a[mask] + 0.5, 0, 255)
out = Image.fromarray(np.dstack([rgb, alpha]).astype(np.uint8), "RGBA")
for path in (
    "Preferences/Textures/project/types/toml.png",
    "Preferences/Textures/project/types/light/toml.png",
):
    out.save(path, optimize=True)
PY
```

旧图 `Preferences/Textures/toml_icon.png` 本身留在原处不动（旧样式仍引用它）。

## 为什么是 64×64 / 32×32

编辑器资源包里的原图是 256×256–2048×2048，而 `egui_extras` 0.35 的图片加载器**忽略 size hint**
（`ImageCrateLoader::load(..., _: SizeHint)`），也就是 `ui_image::preload` 的 `vec2(32, 32)` 不会降采样：
一张 2048² 图会占 16 MB 纹理。行图标显示尺寸是 18 px，64² 已留够 2×–3× 余量；
工具栏眼睛显示 16 px，取的就是它的 `@2x` 源（32×32，正好 2×），不需要再放大。

## 重新生成

```sh
python -m pip install UnityPy
python scripts/extract_tuanjie_icons.py --editor "D:/UnityInstalls/2022.3.62t6"
```

脚本会读取 `<editor>/Editor/Data/Resources/tuanjie editor resources`
（Unity 安装里是 `unity editor resources`），按名字取出 Texture2D，Lanczos 缩到 64² 写出。
`types/script.png` / `types/light/script.png` 与 `types/toml.png` / `types/light/toml.png` 不在脚本输出里，
重跑不会覆盖它们（见上文）。

**provenance**：`types/script.png` / `types/light/script.png` 是项目原创 Rust 图标；
`types/toml.png` / `types/light/toml.png` 沿用旧引擎的 `Preferences/Textures/toml_icon.png`（缩到 64²）；
其余图像是 Unity/Tuanjie 编辑器自带素材，不是本项目原创。
