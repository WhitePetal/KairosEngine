# Inspector 重构与 Texture Inspector 需求

**第一轮已实现通用 Inspector 的多实例、锁定、公共信息、标签和引用查询。** 共享编辑会话及 Texture 专属功能仍在计划中。 仓库基线 `7ecf300a`。本文记录用户可见行为，设计稿中的类型名、执行顺序和兼容方案均为提案。后续变更先核对本页需求编号及对应验收。

| 阅读入口 | 用途 |
|---|---|
| [Inspector 技术设计](inspector.md) | 选择、面板实例、编辑会话、保存保护、引用索引、Widget |
| [Texture Inspector 技术设计](texture.md) | 设置演进、转换、校验、持久化、预览和运行时 |
| [分阶段实施与验收](implementation.md) | 依赖顺序、改动范围、测试矩阵、交付和回退 |

## 1. 目标与旧版评估

Inspector 参考 Unity / 团结引擎。选中一个对象即可查看信息并直接修改可编辑属性。具体类型决定展示内容、专属操作、编辑方式和预览。此次重做公共面板，以 Texture 完整验证单选、批量编辑、持久化与预览。未接入的类型仍能查看适用的公共信息。

| 旧版或当前限制 | 对用户的影响 | 新版目标 |
|---|---|---|
| [旧 Project](../../../kairos_editor/src/ui/project_window.rs) 创建具体 Inspector，[旧窗口](../../../kairos_editor/src/ui/inspector_window.rs) 持有对象 | 选择、编辑和窗口同生共灭，难以多开、锁定和跨来源选择 | I1–I3 |
| [中央消息处理](../../../kairos_editor/src/ui.rs) 按类型向下转型，Texture 在写盘前清 Dirty | 失败可能丢失未保存提示，回执可能影响别的选择 | I4 |
| [旧纹理编辑](../../../kairos_editor/src/ui/inspector/texture/edit.rs) 只按 Process 读写，失败回退默认值 | 当前 Load 设置及 GUID、Tags、库来源存在被覆盖的风险 | T5 |
| [旧 Apply 和预览](../../../kairos_editor/src/ui/inspector/texture/mod.rs) 重写缩放和编码，绘制时解码第 0 级 | 预览滞后，处理结果与加载器可能不一致 | T2–T7 |
| [基线面板](../../../kairos_editor_component/src/panels/inspector/library.rs) 已能查看库来源、显式检查更新 | 需保留既有检查范围、缓存和失效规则 | I6 |

## 2. 通用 Inspector

### I1　选择、锁定和多实例

- 当前接入 Project。未来 Hierarchy 等来源能发布选择。空选展示空状态，重选同一对象保留编辑与查看位置。
- 可以同时打开多个 Inspector，各自独立锁定单个对象或一组选中对象。锁定后外部选择变化不切换目标，解锁后跟随当前选择。
- 每个实例独立维护滚动、折叠、列宽、预览高度、缩放、平移、通道和预览 Mip。多个实例检查同一个对象时共享草稿、Dirty、提交结果和错误。
- 资产重命名或移动后按 GUID 跟随。目标删除、身份冲突或不可读时说明原因，禁止将修改写给占用旧路径的新对象。

### I2　同类型批量编辑

相同值按常规展示。不同值以 Mixed Value 展示，数值、枚举显示横线，布尔使用三态。只有用户明确修改的字段才批量写入。各对象保留独立基线、未改字段和校验结果。

| 字段 | 纹理 A | 纹理 B | 共同显示 |
|---|---|---|---|
| Max Size | 1024 | 2048 | — |
| Filter Mode | Linear | Linear | Linear |
| Wrap Mode | Repeat | Clamp to Edge | — |
| Generate Mipmaps | 开 | 关 | 混合 |

只改 Filter Mode 后，两张图的 Max Size、Wrap Mode 和 Mipmap 状态保持各自原值。Apply 逐对象报告结果。成功项清除对应 Dirty，失败项保留草稿和原因。Revert 分别恢复各自最近一次成功保存的配置。

### I3　异类型多选

展示选中数量、类型统计、公共文件信息和适用的 Tags 批量编辑。隐藏类型专属表单和具体资产预览。遵守已有文件标签规则，目录不参与标签写入。

### I4　编辑模式与离开保护

| 模式 | 用户行为 | 本次覆盖 |
|---|---|---|
| Immediate | 修改后立即生效，无 Apply 按钮，由对应领域负责持久化 | 公共机制可用，验证一条真实编辑路径；材质和 Entity 后续接入 |
| Apply / Revert | 修改更新草稿及隔离预览，Apply 提交，Revert 恢复 | Texture 全流程 |

没有修改时禁用 Apply 和 Revert。改回基线自动恢复干净状态。保存失败显示错误并可重试。未提交修改可能丢失时采用方案 A，切换选择、解锁、关闭及正常退出均要覆盖。

| 确认项 | 结果 |
|---|---|
| Cancel | 取消离开，保留原选择、实例和编辑内容 |
| Revert | 放弃受影响草稿，继续原操作 |
| Apply | 等待保存成功再继续；部分失败时停留，展示失败项 |

### I5　布局与控件

```text
┌────────────────────────────────────────┐
│ Inspector                      Lock  ⋮ │
├────────────────────────────────────────┤
│ [图标] 对象名称 / 数量                  │
│        对象类型                         │
├────────────────────────────────────────┤
│ 属性标签                  [编辑控件]    │
│    条件子属性             [编辑控件]    │
│                                        │
│ ▸ Asset Information                    │
│ ▸ References                           │
│ ▸ Asset Library                        │
├────────────────────────────────────────┤
│                    [Revert] [Apply]    │
╞════════════════════════════════════════╡
│ Preview                         工具栏 │
│                预览内容                 │
├────────────────────────────────────────┤
│ Tags    No tags                    ▾   │
└────────────────────────────────────────┘
```

- 标题栏尽量复用 Dock Tab。Header 提供图标、名称、类型和适用的操作。属性区独立滚动，操作条按需固定在属性区底部。预览独立折叠和拖动调高。Tags 按需固定底部。锁图标表示是否跟随选择，点击底部整行可编辑标签。
- 标签左对齐、控件右列，支持拖动列分隔线。常用属性直接平铺，用低对比度斑马纹、少量间距和缩进表达层次，按条件显示相关行。仅低频公共信息使用折叠分组。
- 支持 Tooltip、只读、禁用原因、错误和混合值。优先复用现有 Widget，再评估扩展，通用新交互拆为独立 Widget。遵循现有主题、样式和 Preferences 体系。

### I6　公共信息、来源和标签

- Asset Information 展示路径、GUID、类型、文件大小、修改时间。路径和 GUID 可用行尾图标复制，截断时悬停可查看全文。没有项目资产身份的文件不虚构 GUID。
- Asset Library 仅有来源时展示。保留库名、库 ID、Entry GUID、库内路径、快照、最近一次显式检查和 Check for Updates。处理未绑定、离线、刷新、过期、更新中和失败。沿用逐资产检查及同源组范围。
- Tags 复用 Project 和 Library Browser 的选择器与三态行为。增删标签不应提交或丢弃纹理草稿。

### I7　References

提供直接依赖 Dependencies 和反向引用 Referenced By。基于项目持久 GUID 解析。只读引用栏展示类型图标、资源名和类型，悬停显示完整路径和 GUID。两种引用统一使用小圆角、低对比度底色和闭锁图标，悬停明确提示只读。点击任一引用栏只在 Project 中定位，保留当前选择。栏内的锁仅提示状态，无法切换。禁止替换、拖入赋值和打开资源选择器。引用缺失、目标类型错误、重复 GUID、索引未完成和读取失败均有明确状态。文件变化后更新。项目级查询能力可供其他功能复用。

## 3. Texture Inspector

### T1　尺寸

只读 Original Size。唯一的尺寸编辑入口为 Max Size，下拉候选为 **32、64、128、256、512、1024、2048、4096、8192**。无 Original 选项、Size Mode、独立宽高或比例锁定按钮。新增资产默认值暂定 4096。原图等比缩小，最长边不超过上限，小图不放大。输出尺寸在预览中展示。将策略写入 TextureSettings，已有配置兼容读取，避免隐式改变现有资产。

| 源尺寸 | 批量 Max Size | 输出 |
|---|---|---|
| 4096 × 2048 | 1024 | 1024 × 512 |
| 2048 × 2048 | 1024 | 1024 × 1024 |
| 512 × 256 | 1024 | 512 × 256 |

### T2　格式

直接选择 GPU Texture Format。选择器按 Uncompressed、BC、ETC2、ASTC 等分类，支持搜索、键盘操作、可读名称、当前选项、bpp、Tooltip。不可用项禁用并解释编码能力、项目配置、设备、压缩块或采样兼容性原因。格式变化重新计算约束、预览和数据量。

### T3　Sampler

- Filter Mode 提供 Nearest、Linear。
- Wrap Mode 提供 Repeat、Clamp to Edge、Mirror Repeat、Clamp to Border、Per Axis。Per Axis 展开 U、V、W，保留三轴编辑能力。
- 任意轴使用 Clamp to Border 时展示 Border Color，校验设备兼容性。
- Compare 保留 None 和所有 CompareFunction，默认 None。检查纹理采样类型、比较采样器和渲染绑定兼容性。不得把无效组合交给 GPU。

### T4　Mip 生成与采样

```text
Original Size           1024 × 1024
Max Size                [4096          ▾]
Format                  [RGBA8 Unorm   ▾]

Filter Mode             [Linear        ▾]
Wrap Mode               [Repeat        ▾]
Compare                 [None          ▾]

Generate Mipmaps        [✓]
   Max Mip Level        ━━━━━━━━━● [10]
   Mipmap Filter        [Linear        ▾]
   Anisotropy           [4×            ▾]
   LOD Range            [0] ●━━━━━━● [10]
```

关闭 Generate Mipmaps 后隐藏子行。Mipmap Filter 支持 Nearest、Linear。Anisotropy 合并为 Off、2×、4×、8×、16×，受过滤和设备能力约束。

| 控件 | 职责 | 交互 | Dirty |
|---|---|---|---|
| Max Mip Level | 生成和存储的最高层级，包含该级 | 整数滑动条加直接输入，默认自动完整链，根据输出尺寸和格式更新上限 | 是 |
| LOD Range | 运行时采样范围 | 浮点双滑块加直接输入，默认覆盖实际生成范围，最小值不大于最大值 | 是 |
| Preview Mip | 查看已生成的层级 | 整数滑动条，最右为 0，左移增加级别 | 否 |

三者独立。仅收窄 LOD Range 不裁剪已生成的层级。后续根据实际游戏开发反馈再评估简化。

### T5　资产与运行时

项目 PNG 是规范资产，配置在同一份 `.png.meta` 的 TextureAssetLoader 加载设置中。只更新目标配置，保留 GUID、类型、Tags、库来源和其他记录，源 PNG 字节不变。共用引擎转换能力。Apply 后验证已加载纹理重新加载和 GPU 缓存失效。预览失败、持久化失败和运行时刷新失败应能区分。

### T6　单选预览

参考 Unity / 团结引擎，工具栏紧凑，低频操作放入菜单。

```text
╞══════════════════════════════════════╡
│ Preview     R G B A    Mip ───────● │
│                                      │
│                图像                  │
│                                      │
│     1024 × 1024   RGBA8 Unorm        │
│         11 Mips   5.33 MiB           │
└──────────────────────────────────────┘
```

- 默认 Fit、等比展示。滚轮以光标为中心缩放，中键拖动平移，支持 1:1、双击复位及棋盘格透明背景。
- RGB、RGBA、单通道灰度及自由通道组合。悬停查看当前级像素坐标和 RGBA。支持原图与处理结果切换。
- 拖动 Mip 滑动条实时切换真实层级。仅一层时无需可操作的滑动条。显示当前级、对应尺寸及数据大小、输出尺寸、格式、总级数和整链数据量。与磁盘文件大小区分。
- 草稿异步预览，无需 Apply，不改变场景纹理。连续编辑只显示匹配当前请求的结果。

### T7　多选预览

同类型多选显示自适应网格。可放大其中一张并返回，编辑范围保持原多选。通道和 Mip 操作可作用于网格，逐图处理有效范围。批量修改后更新各自预览，单张失败不阻塞其他项。

## 4. 验收入口与后续范围

以 [demo_floor.png](../../../res/textures/demo_floor.png) 和 [demo_floor.mat](../../../res/materials/demo_floor.mat) 验证双向引用。其他样例及异常路径见[验收矩阵](implementation.md)。验收使用临时副本。

后续再做 Material、Mesh、Audio、Shader、Script、Font、Entity/Component、库条目等具体 Inspector。此次手写 Texture，给反射、字段注解、Default / Custom Inspector、用户注册留出接入位置。Inspector History 与统一 Undo / Redo 一起规划。递归依赖图、引用替换与修复、平台覆盖、自动压缩、Normal Map 专用处理、Streaming 及 3D/Array/Cubemap 的实际加载和预览另行规划。
