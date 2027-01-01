<!-- @author kongweiguang -->

# GMark 视觉与配色设计规范（DESIGN.md）

> 本文档是 GMark 桌面端界面与 Markdown 渲染配色的单一设计规范源，约束窗口外壳、工作区导航、编辑器、富文本渲染、源码视图、浮层与导出主题的色彩架构与可读性底线。

---

## 一、设计北极星（六行决策）

1. **用户与任务**：桌面端（Windows / macOS / Linux，默认视口 `1280×800`，兼容窄窗 `680×620`）长时间写作、阅读、整理技术文档与结构化数据（Markdown / Source / JSON / CSV / SVG / Mermaid / LaTeX）的知识工作者与开发者。
2. **主角与主动作**：编辑区文档内容是绝对主角，阅读与连续编辑是唯一主动作；侧栏、Tab 栏、状态栏、块操作控件、列表标号和辅助浮层一律降对比、降饱和，退居背景。
3. **基线与偏离**：沿用桌面编辑器成熟布局（左侧导航 + 顶部连续 Tab + 居中正文 + 底部精简状态栏）与 Apple/Zed 的克制实色层次；偏离“高饱和纯黑/纯白 IDE 默认值”，采用**纸墨低疲劳对比度（11:1–14:1）**与**结构退后、语义精准**的出版物渲染体系。
4. **方向**：**Paper & Ink（纸墨秩序）**——以极柔和的实色明度阶梯区分空间，以精准且克制的语义色承载链接、行内代码、高亮、Callout 与代码语法，零装饰性卡片和无意义玻璃泛滥。
5. **字体、色彩、主视觉**：正文采用系统无衬线混排（16px / 行高 1.6），代码与源码采用等宽字体（15px）；默认提供第一方专属 **Gmark** 调色板（晴雾宣纸浅色 `#FCFCFD` + 深墨 `#18202C` + 钴蓝 `#2B6CE6` + 浅蓝胶囊行内代码 `#EEF2FA`/`#3749B8`；星夜石板深色 `#161A23` + 月霜 `#E2E8F2` + 亮蔚蓝链接 `#5C9DFF` + 主按钮 `#3574F0`），同时保留并校准 `Paper`、`Xcode`、`Fleet`、`Obsidian`、`Claude` 五套经典调色板（共 6 家族 / 12 主题）；主视觉就是干净、有呼吸感的 Markdown 文档流本身。
6. **动效与状态**：控件反馈即时、克制（遵循 `reduced_motion`、`reduced_transparency`、`high_contrast` 三项无障碍偏好）；清晰区分默认、悬停、键盘焦点、选中、禁用、已完成（任务列表）与错误态，状态变化不抖动、不改盒尺寸。

---

## 二、色彩架构：两层单一事实源

禁止在业务渲染代码里写死非透明色值，禁止同一类 UI 混读两套色表。全应用配色严格收敛为两层：

### 1. 应用壳层：`WorkbenchThemeTokens`（`colors.workbench.*`）
负责**文档内容之外的所有界面表面与控件**：窗口外框、菜单栏、侧栏、Tab 栏、状态栏、多窗格分屏线、按钮、输入框、开关、弹窗、命令面板、查找替换栏、Slash 菜单、选中浮动栏、右键菜单、偏好设置窗口、Tooltip。

#### 实色表面明度阶梯（所有主题必须遵守）
* **浅色模式**（从外到内逐步提亮，浮层最亮）：
  `tab_strip` < `app_background` / `navigation_surface` < `solid_surface`（代码块/次级面） < `editor_surface`（正文主纸面） ≤ `elevated_surface`（浮层/菜单/Tooltip）
* **深色模式**（外框与 Tab 栏最深，编辑区适中，浮层略抬升）：
  `tab_strip` ≤ `app_background` / `navigation_surface` < `editor_surface` < `elevated_surface`
* **核心不变量**：
  * 所有内置主题（无论深色还是浅色）中，`tab_strip_background != workbench.editor_surface`，确保 Windows Terminal 风格活动 Tab（与 `editor_surface` 同色）能自然浮出并与正文连续一体。
  * 所有浮层（弹窗、下拉列表、右键菜单、查找栏、Tooltip、偏好设置卡片）必须通过 `workbench.material(SurfaceKind::..., visual_preferences)` 解析背景、边框与阴影，从而自动闭环支持「降低透明度」与「增强对比度」。
  * `workbench.text_inverse` 语义明确为 **On-Accent / On-Danger 主按钮前景色**（在蓝、靛蓝、紫、陶土、红等中暗高饱和强调色上统一为 `#FFFFFF`），不得用 `text_inverse == #000000` 充当深浅模式判定标志。

### 2. 文档内容层：`ThemeColors` 文档语义 Token
负责**文档内容排版、语法高亮与导出**：

| 语义分组 | 核心 Token | 设计规则 |
| :--- | :--- | :--- |
| **画布与正文** | `editor_background`, `text_default`, `text_placeholder`, `cursor`, `selection`, `active_line_bg` | 正文与底色保持舒适高对比（≥ 10:1），深色尽量避免纯黑 `#000` 配纯白 `#FFF`；`active_line_bg` 在 Markdown 源码模式与独立源码视图间统一消费。 |
| **查找命中高亮** | `find_match_bg`, `find_match_active_bg` | 与蓝色/主题色文本选区 `selection` 解耦：所有匹配项使用柔和琥珀底 `find_match_bg`，当前聚焦命中升级为高辨识暖琥珀底 `find_match_active_bg` 加 1px 细描边；当选区与当前命中完全重合时抑制重复选区叠加，避免蓝橙混色发灰；同步覆盖 Markdown 渲染/源码/分屏、大文档源码视图与 JSON 图谱节点。 |
| **透明媒体底纹** | `media_backdrop_light`, `media_backdrop_dark`, `media_backdrop_border` | 仅当解码后的本地 PNG/SVG 实际包含透明像素（`alpha < 255`）时按图片等比矩形铺设 12px 柔和棋盘底纹与 1px 细描边，不透明照片零附加框线；深色主题使用中性雾灰棋盘（对纯黑描边 ≥ 5.5:1 且对纯白描边 ≥ 3.0:1），既防止黑线透明图消失，也不出现刺眼纯白方块。 |
| **标题与层级** | `text_h1`..`text_h6` | 不做彩虹标题；H1–H2 可比正文深/亮半档强化锚点，H5–H6 略降对比。 |
| **行内强调** | `text_link`, `inline_code_bg`, `inline_code_text`, `highlight_bg` | 链接在深色模式下提亮降饱和防发糊；行内代码与代码块解耦，使用独立圆角胶囊背景 + 专属字色（不与 `TextRun.background_color` 叠加双层底色）；Markdown `==highlight==` 与 HTML `<mark>` 共用 `highlight_bg` 暖荧光底色。 |
| **结构退后元素** | `list_marker`, `task_checked_text`, `text_quote`, `border_quote`, `separator_color` | 列表圆点与序号用 `list_marker` 降一阶明度，不与正文粘连；已完成任务项使用 `task_checked_text` 柔化并带柔和删除线。 |
| **Callout 语义** | `callout_{note,tip,important,warning,caution}_{bg,border}` | **全主题统一语义色相**：Note 蓝、Tip 绿、Important 紫、Warning 琥珀橙、Caution 珊瑚红；背景为对应色相的轻透明底（亮色 8%–10%，深色 12%–15%）。 |
| **代码与注释** | `code_bg`, `code_text`, `code_syntax_*` (11 类), `comment_bg` | 所有语法 Token 在 `code_bg` 上须达可读对比度（浅色严禁亮黄字配白/浅灰底）；HTML 注释块使用 `code_syntax_comment`，不得借用链接色。 |
| **表格与脚注** | `table_border`, `table_header_bg`, `table_cell_bg`, `table_axis_*`, `footnote_*` | 边框克制柔和，表头底色与正文区分明但不厚重。 |

---

## 三、全组件配色覆盖矩阵

| 组件域 | 涉及组件 | 配色来源 | 关键规则 |
| :--- | :--- | :--- | :--- |
| **窗口与导航** | 菜单栏、侧栏、文件树、大纲、状态栏、分屏线 | `workbench.*` | 统一实色分层，悬停用 `control_hover`，焦点用 `focus_ring` |
| **标签栏** | Tab 栏、活动 Tab、非活动 Tab、分隔线、未保存圆点 | `tab_strip_background` + `workbench.editor_surface` / `accent` | 活动 Tab 与 `editor_surface` 无缝连接，禁止同色融合 |
| **偏好设置 & 弹窗** | 偏好设置页、选项按钮、下拉列表、确认弹窗 | `workbench.material(Elevated/Solid)` + `workbench.accent` / `text_inverse` | 全部收口到 `workbench`，消除旧 `dialog_*` 双轨 |
| **瞬态浮层** | Tooltip、命令面板、Slash 菜单、选中浮动栏、查找替换栏、右键菜单 | `workbench.material(Elevated/Glass)` | 统一边框、阴影与高对比度降级 |
| **Markdown 渲染** | 标题、段落、行内代码、高亮、链接、列表、任务、引用、Callout、代码块、表格、脚注、HTML、注释 | `ThemeColors` 文档语义 Token | 内容主角、结构退后、语义不跨界借用 |
| **源码与结构化视图** | 源码视图、JSON 图谱、LaTeX 公式、Mermaid、图片/SVG 预览、导出 HTML | `ThemeColors` + `workbench` | 源码当前行统一用 `active_line_bg`；查找命中统一消费 `find_match_bg` / `find_match_active_bg`；独立图片/SVG 预览与文档内嵌透明 PNG/SVG 统一消费 `media_backdrop_*`；图片缩放工具栏经 `workbench.material(Glass)` 解析；Mermaid 按当前调色板派生 `MermaidThemePalette`（节点、边框、连线、标签底、子图、时序图便签、12 色饼图与 GitGraph），并进入缓存键与导出链路同步 |

---

## 四、内置调色板规范（6 套 × 深/浅 = 12 主题）

| 调色板 | 定位 | 浅色编辑底 / 正文 / 强调 | 深色编辑底 / 正文 / 强调(按钮) / 链接 |
| :--- | :--- | :--- | :--- |
| **Gmark（默认）** | GMark 第一方专属调色板（晴雾宣纸 / 星夜石板），品牌钴蓝与高耐看层级 | `#FCFCFD` / `#18202C` / `#2B6CE6` | `#161A23` / `#E2E8F2` / `#3574F0` / `#5C9DFF` |
| **Paper** | 纸墨出版感（Warm Paper / Soft Graphite），长文最护眼 | `#FAF9F6` / `#24272B` / `#2563EB` | `#1E2026` / `#DCE1EA` / `#2563EB` / `#6CB4FF` |
| **Xcode** | Apple 生态经典冷灰蓝 | `#FFFFFF` / `#000000` / `#007AFF` | `#292A30` / `#FFFFFF` / `#0A84FF` / `#52A9FF` |
| **Fleet** | JetBrains 冷靛蓝工程感 | `#FFFFFF` / `#181818` / `#726CF9` | `#18191B` / `#E0E1E4` / `#726CF9` / `#87C3FF` |
| **Obsidian** | 经典中性灰 + 紫罗兰知识库感 | `#FFFFFF` / `#222222` / `#9873F7` | `#1E1E1E` / `#DADADA` / `#8A5CF5` / `#A68AF9` |
| **Claude** | 暖羊皮纸 + 陶土红编辑感 | `#FAF9F5` / `#141413` / `#D97757` | `#141413` / `#FAF9F5` / `#C6613F` / `#C46849` |

---

## 五、质量与可读性底线（由单元测试强守卫）

1. **WCAG 对比度护栏**：
   * 正文 `text_default` on `editor_background` ≥ `7.0:1`（AAA 级舒适阅读）
   * 链接 `text_link` on `editor_background` ≥ `4.5:1`（AA 级）
   * 主按钮 `workbench.text_inverse` on `workbench.accent` ≥ `3.8:1`（大字重按钮清晰可读，Gmark / Paper ≥ `4.5:1`）
   * 行内代码 `inline_code_text` on `inline_code_bg` ≥ `4.5:1`
   * 代码语法高亮（除注释外的全部核心语法类）on `code_bg` ≥ `4.0:1`
   * 查找当前活跃命中叠加底色（`find_match_active_bg` over `editor_background`）与正文 `text_default` 对比度 ≥ `4.5:1`，且 `find_match_bg` / `find_match_active_bg` / `selection` 三者互异
   * 深色主题透明媒体棋盘双色块对纯黑描边 ≥ `4.5:1`、对纯白描边 ≥ `3.0:1`
2. **表面分层护栏**：所有内置深/浅主题均满足 `tab_strip_background != workbench.editor_surface`。
3. **无障碍闭环护栏**：`reduced_transparency` 与 `high_contrast` 必须作用于所有浮层材质（含 Tooltip、偏好设置、图片缩放工具栏与文档宿主菜单）。
4. **序列化向后兼容**：新增 Token（`inline_code_bg`, `inline_code_text`, `highlight_bg`, `list_marker`, `task_checked_text`, `active_line_bg`, `find_match_bg`, `find_match_active_bg`, `media_backdrop_light`, `media_backdrop_dark`, `media_backdrop_border`）在旧主题 JSON 反序列化时均提供安全派生默认值，旧用户 TOML 配置中的 `paper` / `xcode` / `fleet` / `obsidian` / `claude` 100% 保持原选择。
