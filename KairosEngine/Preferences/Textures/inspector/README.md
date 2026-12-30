# Inspector 图标

9 张 PNG 来自本机团结引擎 2022.3.62t6 的编辑器资源包。暗色图标在本目录，浅色图标在 `light/`，复制图标共用一张。锁和标签的两套 @2x 像素与本机 Unity 2022.3.62f1 匹配。按资源路径提取可区分同名的亮暗皮肤。

| 文件 | 资源包路径 | 绘制尺寸（逻辑像素） |
|---|---|---|
| `unlocked.png` | `builtin skins/{dark,light}skin/images/in lockbutton@2x.png` | 16 × 16 |
| `locked.png` | `builtin skins/{dark,light}skin/images/in lockbutton on@2x.png` | 16 × 16 |
| `tag.png` | `builtin skins/{dark,light}skin/images/assetlabelicon@2x.png` | 20 × 15 |
| `locate.png`（保留素材，引用栏已停用） | `stylesheets/northstar/images/{d_pick,pick}@2x.png` | 16 × 16 |
| `copy.png` | `tuanjieai/assistant/resources/icons/icon-copy.png` | 14 × 14，按字段文字色着色 |

在 Rust 工作区根目录运行下列命令可复现。脚本依赖 UnityPy，编辑器运行时只需要 PNG。此模式只写 Inspector 目录。

```sh
python3 scripts/extract_tuanjie_icons.py --inspector-only --editor /Applications/Tuanjie/Hub/Editor/2022.3.62t6
```

这些图标是第三方编辑器素材。此处记录来源，未核实再分发授权。
