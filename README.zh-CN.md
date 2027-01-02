<!-- @author kongweiguang -->

<div align="center">
  <img src="assets/icon/gmark-icon-256.png" width="80" alt="Gmark 图标" />
  <h1>Gmark</h1>
  <p><strong>把 Markdown 写作、原生 Typst 排版、代码阅读导航与结构化数据浏览放进同一个本地工作台。</strong></p>
  <p>Live 负责直接编辑，Source 提供零 LSP 代码阅读与符号跳转，Typst 提供离线增量预览与矢量导出；JSON Graph、CSV/TSV 表格和 PDF 阅读覆盖常见本地文件。</p>
  <p>
    <a href="README.md">English</a>
    ·
    <strong>简体中文</strong>
  </p>
  <p>
    <a href="https://github.com/kongweiguang/gmark/releases">下载</a>
    ·
    <a href="#快速开始">快速开始</a>
    ·
    <a href="gmark-docs/README.md">功能示例</a>
    ·
    <a href="https://github.com/kongweiguang/gmark/issues">问题反馈</a>
  </p>
</div>

<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/gmark-hero-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/gmark-hero-light.png" />
    <img
      src="assets/screenshots/gmark-hero-light.png"
      width="1040"
      alt="Gmark 完整窗口：左侧工作区打开 Markdown 渲染总览，主编辑区以 Live 视图显示标题、行内格式与数学公式"
    />
  </picture>
</div>

Gmark 使用 Rust 与 GPUI 构建。文档始终是磁盘上的普通文件：不需要账号，不会为了编辑而上传内容，也不会把 Markdown 或 Typst 转换成专有格式。最新正式版和下载地址请查看 [GitHub Releases](https://github.com/kongweiguang/gmark/releases/latest)。

## 一份 Markdown，四种视图

| 视图 | 用途 |
| --- | --- |
| **Live** | 直接编辑渲染后的标题、列表、任务、表格、Callout、公式等内容块。 |
| **Source** | 使用带行号、语法高亮和结构折叠的源码编辑器精确控制文本。 |
| **Split** | 同时查看源码与渲染结果，适合校对语法和复杂内容。 |
| **Preview** | 隐藏编辑状态，专注阅读、检查与展示。 |

四种视图共享同一份 Markdown。下图是 [基础 Markdown 示例](gmark-docs/markdown/01-markdown-basics.md) 的 Split 视图。

<p align="center">
  <img
    src="assets/screenshots/gmark-markdown-split.png"
    width="1040"
    alt="Gmark Split 视图：左侧 Markdown 源码与右侧标题、引用和嵌套列表并排显示"
  />
</p>

Markdown 当前支持：

- 标题、段落、粗体、斜体、删除线、下划线、高亮（`==...==`）、上标、下标、行内代码、链接、GFM 裸 URL 自动链接（`https://`、`www.`、`localhost`）、行内图片与链接包图徽章。
- 有序/无序/任务列表、引用、GFM Callout、脚注、定义列表、分隔线、YAML Frontmatter（导出自动剥离）和注释。
- 原生表格（支持宽表自动折行适配与长表滚动表头吸顶）、代码块与语法高亮、行内/块数学公式、深浅主题统一配色的 Mermaid 图表（含可缩放的大图检视弹窗）、安全 HTML 子集和本地资源卡片。
- 应用内相对链接路由与跨文档标题锚点跳转（`./doc.md#章节`）、选区格式工具栏、块操作区、右键菜单、斜杠菜单、命令面板、未保存文档原地切换格式与语言，以及复制为 Markdown。
- 查找替换、跳转到行、语法感知拼写检查、标记与括号自动配对、转义触发符无损往返、标题/Callout 折叠、可配置的默认自动换行、专注和打字机模式。

## 原生 Typst 排版与离线导出

在**工作区目录**模式下，已保存的 `.typ` 文件优先使用本机安装的包，其次读取 Typst 官方缓存。要使用 `@preview/shadowed:0.4.0` 等尚未安装的包，请打开**设置 → Typst → 下载缺失的包**。此开关默认关闭，开启后仅从 Typst Universe 获取缺失的 `@preview` 包。缓存后，关闭开关也能离线预览和导出 PDF、PNG、SVG。未保存的文档和**仅当前文件**模式均不加载外部包。

Gmark 内置纯 Rust **Typst 0.15.1** 排版引擎，无需安装外部 CLI 或拉取网络包即可在本地完成写作、实时预览与导出。下图展示离线双语 [Typst 排版示例](gmark-docs/typst/showcase.typ) 的分屏视图（随页面深/浅主题自动切换护眼暗色或白纸预览）：

<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/gmark-typst-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/gmark-typst-light.png" />
    <img
      src="assets/screenshots/gmark-typst-light.png"
      width="1040"
      alt="Gmark Typst 分屏视图：左侧显示带语法高亮与折叠的 Typst 源码，右侧实时渲染分页矢量预览与底部浮动控制条"
    />
  </picture>
</div>

新建或直接打开 [gmark-docs/typst/showcase.typ](gmark-docs/typst/showcase.typ) 即可在本地体验实时编译与双向同步，例如：

```typst
#set page(paper: "a4", margin: 20mm)
#set heading(numbering: "1.1")

= 排版与公式示例

行内公式 $E = m c^2$ 与独立公式均在本地毫秒级增量编译：

$ integral_(-infinity)^infinity e^(-x^2) dif x = sqrt(pi) $

#table(
  columns: (auto, 1fr),
  [*导出格式*], [*内置离线能力*],
  [PDF / PNG / SVG], [带 `/Outlines` 书签的矢量 PDF、长图 PNG、多页 SVG],
  [Markdown], [基于语法树无正则转为可编辑 GFM `.md`],
)
```

- **三种视图（默认 `Split`、`Source`、`Preview`）**：左侧编辑 `.typ` 源码，右侧实时增量编译预览；输入中途出现语法错误时保留上一帧有效画面，绝不白屏闪烁。
- **主题跟随护眼预览**：预览默认「跟随应用主题」，浅色显示纯净白纸、深色自动切换色相保持的暗炭护眼纸面且零重编译；也可在设置中固定为「始终保持白纸」校对印刷外观（导出的 PDF/PNG/SVG 始终忠实保留文档原始配色）。
- **双向同步与跨标签实时影子编译**：点击预览页面或文档大纲可精准反向跳回对应源码区间；在源码光标处按 `Ctrl+Alt+J`（macOS 为 `Cmd+Alt+J`）或点击预览浮动条定位按钮，可正向滚动到目标页并展示柔和强调带（自动区分正文标题与 `#outline()` 目录副本）。在工作区沙箱下修改被 `#include` / `#import` 引用的未保存子 `.typ` 标签页无需先落盘即可实时生效，并自动加载 `<workspace>/fonts` 项目本地字体。
- **专属顶栏菜单、诊断抽屉与双向格式转换**：顶栏 **Typst** 菜单内置 10 项常用语法片段插入与缩放/翻页工具，底部状态栏与可折叠诊断抽屉支持点击直达错误行列；支持离线导出带 `/Outlines` 书签的 **PDF**、自动降采样防 OOM 的连续长图 **PNG**、多页序列 **SVG**，以及基于语法树无正则转回可编辑 **Markdown（`.md`）**。
- **Markdown 默认离线 Typst PDF 引擎**：Markdown 导出 PDF/PNG 默认直接使用内置 Typst 引擎（默认出版级白底纸张配色，可选跟随编辑器主题，并支持直接导出 `.typ` 源码），同时保留 Chromium / Edge 浏览器后端以兼容复杂原生 HTML 文档。

## 代码阅读与零 LSP 导航

无需运行重量级 LSP 服务器，Source 视图即可在本地完成代码阅读、符号跳转与高频导航辅助。

<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/screenshots/gmark-code-dark.png" />
    <source media="(prefers-color-scheme: light)" srcset="assets/screenshots/gmark-code-light.png" />
    <img
      src="assets/screenshots/gmark-code-light.png"
      width="1040"
      alt="Gmark Source 视图：带语法高亮、折叠与同名标识符高亮的 Rust 代码，符号旁锚定显示带 RS/TS 标识的语法高亮定义列表，左侧为支持紧凑文件夹、默认显示点前缀隐藏文件、置灰 .gitignore 目录且含 5 枚快捷按钮的虚拟化文件树"
    />
  </picture>
</div>

- **零 LSP 符号跳转与定义列表**：按住 `Ctrl`/`Cmd` 悬停标识符显示下划线与手型指针，`Ctrl`/`Cmd`+点击或 `F12` 跳转到定义；多处定义时在符号旁弹出内容自适应的语法高亮定义列表，未找到定义时弹出锚定提示气泡，落地后自动居中并短暂高亮目标行。
- **跨文件与跨模式历史导航**：支持鼠标侧键（后退 / 前进）与 `Alt+Left` / `Alt+Right` 沿点击与跳转轨迹精确回退/前进，覆盖源码与 Markdown 视图，并自动受弹窗与浮层保护。
- **高密度代码阅读辅助**：内置 20+ 语言语法高亮、折叠感知的语义粘性作用域顶栏（Sticky Scroll）、代码折叠、括号配对与同名标识符高亮、缩进参考线、可持久化的默认自动换行（单标签可独立覆盖）、未保存文档原地切换格式与源码语言，以及 500ms 闪烁光标。
- **现代工作区文件树**：虚拟化文件树支持紧凑显示单子目录链（如 `crates / app / src`）与按段点击导航，默认将 `.gitignore` 匹配项置灰并对折叠中的忽略目录按需懒加载，且默认显示以 `.` 开头的隐藏文件与文件夹并与跨文件搜索保持一致（始终排除 `.git`）。支持外部文件/文件夹直接拖入复制，并在项目根行提供 5 枚快捷按钮（新建文件、新建文件夹、刷新、全部折叠、定位当前文件）。

## 结构化数据，直接看清

### JSON Graph

标准 JSON 默认以交互式 Graph 打开。可以搜索节点、缩放画布、折叠分支、聚焦子树，也可以查看 JSONPath 并跳到对应源码。图中通过校验的修改会写回同一份 JSON 文本。

<p align="center">
  <img
    src="assets/screenshots/gmark-json-graph.png"
    width="1040"
    alt="Gmark JSON Graph 深色界面：完整窗口内显示根对象、features、workspace、checks 节点与缩放控制"
  />
</p>

Graph 单次最多展示 1,500 个项目，图内编辑的目标源码片段上限为 256 KiB。JSONL / NDJSON 则按记录浏览，并可切换到源码。

### CSV 与 TSV

CSV、TSV 与 TAB 文件默认以表格打开。可以编辑单元格、增删行列、筛选和排序，也可以拖动或双击调整列宽、冻结首列，或切换到源码。下图打开的是 [CSV 示例](gmark-docs/data/table/sample.csv)。

<p align="center">
  <img
    src="assets/screenshots/gmark-csv-table.png"
    width="1040"
    alt="Gmark 浅色表格显示 12 行、6 列 CSV 数据，表格上方有筛选、冻结首列和新增行控件"
  />
</p>

## 原生 PDF 阅读

PDF 以只读方式按页渲染，可缩放、适应宽度或页面、全文搜索，也可选中文字复制。在 PDF 菜单中选「大纲」可从侧栏按书签跳页，选「文档信息」可查看文件格式和路径。下图是 [PDF 示例](gmark-docs/data/pdf/sample.pdf) 的第一页。

<p align="center">
  <img
    src="assets/screenshots/gmark-pdf-viewer.png"
    width="1040"
    alt="Gmark PDF 阅读器：示例文档第一页与页码、缩放、适宽和搜索控件"
  />
</p>

## 设置与默认打开方式

设置页按三组列出十个分区，可在顶部搜索设置项。

- **基础与外观**　通用、外观与主题、工作区与状态栏
- **文档与格式**　编辑器、文件与打开方式、Markdown、Typst
- **系统与扩展**　快捷键、插件与扩展、关于与更新

在「文件与打开方式」中，Markdown、Typst（`Split` / `Source` / `Preview`）、JSON、JSONL 和 CSV / TSV 可分别选择默认打开视图，同时可调整大文件门槛（支持分页的文本超过门槛时优先以分页源码打开）。SVG 默认预览，也可选源码或分屏；图片和 PDF 固定以只读预览打开，纯文本固定以源码打开。在「编辑器」分区中，可通过内置可搜索字体选择器配置兼容 VS Code 格式的逗号分隔**编辑器字体回退链**（带主/回退标记、别名解析与中英混排实时预览），以及**默认自动换行**和 **Markdown 表格表头吸顶**。在「工作区与状态栏」中可开关**紧凑显示单子目录文件夹**与点前缀隐藏文件显示。在「Typst」分区中，可独立配置纸张规格（`A4` / `Letter` / `A5`）、默认预览适配、预览纸面外观（跟随应用主题 / 始终保持白纸）、编译触发节奏（实时 / 均衡 / 保存时）、本地文件沙箱策略（工作区 / 仅当前文件）与按需下载缺失的 `@preview` 包开关。

<p align="center">
  <img
    src="assets/screenshots/gmark-settings.png"
    width="1040"
    alt="Gmark v0.3.1 设置页左侧为三组十个分区，右侧的「文件与打开方式」按文件格式列出默认视图"
  />
</p>

## 当前能力

| 领域 | 已实现能力 |
| --- | --- |
| **Markdown 编辑** | Live / Source / Split / Preview、扩展 Markdown、GFM 裸 URL 自动链接、一等行内图片与链接包图徽章、相对链接与标题锚点导航、宽表自动折行与表头吸顶、Callout、任务、脚注、安全 HTML、资源卡片。 |
| **Typst 排版** | 内置离线 Typst 0.15.1、Source / Split / Preview、主题跟随护眼预览、源码↔预览双向同步（`Ctrl+Alt+J` / `Cmd+Alt+J` 与点击反跳）、跨标签 `#include` 影子同步、`<workspace>/fonts` 本地字体、诊断栏、片段插入与 `.typ` ↔ `.md` 互转。 |
| **代码与源码** | 行号、语言感知高亮、结构折叠、语义粘性作用域顶栏（Sticky Scroll）、默认自动换行设置、闪烁光标、查找替换、行尾切换、未保存文档原地切换格式与语言；严格 JSON/JSONL 内置格式化。`Ctrl`/`Cmd`+悬停显示符号下划线；`Ctrl`/`Cmd`+点击或 `F12` 提供零 LSP 跳转到定义，带锚定语法高亮选择器、未找到气泡和跳转目标高亮。鼠标侧键（后退/前进）或 `Alt+Left`/`Alt+Right` 跨模式浏览导航历史。 |
| **数学与图表** | LaTeX 源码输入、二维公式编辑、符号/结构面板；深浅主题统一配色的 Mermaid Source / Preview / Split 与可缩放检视大图弹窗（原子导出 SVG）。 |
| **结构化数据** | JSON Graph（支持触摸板捏合缩放）、JSON/JSONL 结构导航、CSV/TSV 虚拟化表格（列宽调整、首列冻结、连续横滚、筛选排序、原子增删行列与源码定位）。 |
| **工作区** | 虚拟化文件树（紧凑单子目录折叠与路径段导航、`.gitignore` 命中项降调显示、忽略目录惰性展开、默认显示点前缀隐藏文件并与搜索保持一致且始终排除 `.git`）、外部文件/文件夹拖入复制、项目根紧凑工具栏（新建文件、新建文件夹、刷新、全部折叠、定位当前文件）、大纲、跨文件正则搜索与替换（遵循 `.gitignore` 与路径过滤，逐文件原子写回）、快速打开、命令面板、多标签、多窗格、多窗口和会话恢复。 |
| **大文件** | 支持分页的文本（含 Markdown 与 Typst）默认超过 16 MiB 时进入 Paged Source，按可见区域读取，支持搜索、编辑和保存。 |
| **资源与预览** | 位图缩放、SVG 源码与预览、原生 PDF 阅读、跨视图触摸板双指捏合与 `Ctrl`/`Cmd`+滚轮缩放、拖放和资源插入。 |
| **导出** | Markdown 支持导出 HTML、内置离线 Typst PDF/PNG（默认纸张浅色主题，可选跟随编辑器主题或切换浏览器后端）与 `.typ` 源码；Typst 支持离线导出 PDF、PNG、SVG 与 Markdown（`.md`）。 |
| **保存与恢复** | 可选延时自动保存、外部修改检查、原子写回、异常退出恢复和冲突保护。 |
| **个性化** | 内置 Gmark（默认）、Paper、Xcode、Fleet、Obsidian、Claude 六个主题家族，可选浅色、深色或跟随系统。支持兼容 VS Code 格式的自定义字体回退链与内置可搜索字体选择器（含中英混排实时预览），以及声明式主题包、Markdown 样式包、语言包、代码片段、导出模板、热重载、内置插件开关与视觉无障碍选项。 |

PDF 和 PNG 导出默认通过内置 Typst 引擎完全离线完成，无需外部浏览器；在设置中为复杂原生 HTML 文档切换为浏览器后端时，将调用本机 Chrome、Chromium 或 Edge（Windows 下首选浏览器启动失败时会自动尝试其他已安装的 Chromium 系浏览器）。

## 支持的文件

| 文件类型 | 可用视图与操作 |
| --- | --- |
| Markdown | Live / Source / Split / Preview，完整写作、渲染与导出（HTML / PDF / PNG / Typst） |
| Typst (`.typ`) | Source / Split / Preview，离线增量预览、双向同步与导出（PDF / PNG / SVG / Markdown） |
| JSON | 交互式 Graph、结构编辑、Source 与 Split |
| JSONL / NDJSON | Source、逐条记录结构、搜索与导航 |
| CSV / TSV / TAB | 可编辑表格、筛选、列导航、Source 与结构视图 |
| SVG | 可编辑源码、实时预览与 Split |
| PNG / JPEG / GIF / WebP / BMP / ICO | 图片预览、缩放与适应宽度 |
| PDF | 原生分页阅读、书签大纲、文本选区复制与全文查找 |
| 纯文本与代码 | Source、行号、语法高亮、折叠与查找替换 |
| 超过 Resident 阈值的文本 | Paged Source，按可见区域读取 |

Source 内置语言识别覆盖 Rust、JavaScript/TypeScript、JSON/JSONL、Markdown、Typst、Bash、C/C++、C#、CSS、Go、HTML、Java、PHP、Python、Ruby、YAML、TOML、SQL、Lua、Swift、PowerShell、Dockerfile/Containerfile、Mermaid 等常见文本格式。

## 功能示例

文档截图使用随仓库提供的 [`gmark-docs/` 示例](gmark-docs/README.md)。

- [渲染总览](gmark-docs/markdown/00-rendering-showcase.md)：行内格式、块结构、资源、公式、Mermaid 与安全 HTML。
- [基础 Markdown](gmark-docs/markdown/01-markdown-basics.md)：段落、列表、任务、表格和链接。
- [代码示例](gmark-docs/markdown/02-code.md)：多语言代码块与语法高亮。
- [数学公式](gmark-docs/markdown/03-math.md)：行内公式、块公式、矩阵和结构编辑。
- [Mermaid 图表](gmark-docs/markdown/04-mermaid.md)：流程、时序、状态、类图等示例。
- [交互渲染](gmark-docs/markdown/05-interactive-rendering.md)：搜索、折叠和宽表等操作。
- [结构化数据](gmark-docs/data/README.md)：JSON、JSONL、CSV、TSV 与 SVG 样本。
- [PDF 样本](gmark-docs/data/pdf/sample.pdf)：分页阅读、缩放与查找。
- [Typst 离线排版样本](gmark-docs/typst/showcase.typ)：纯内置 Typst 0.15.1 双语多页排版、公式、表格、代码与 PDF/PNG/SVG/Markdown 导出。

## 快速开始

前往 [GitHub Releases](https://github.com/kongweiguang/gmark/releases) 下载对应平台的安装包。

| 平台 | 安装包 |
| --- | --- |
| Windows x64 | Setup EXE |
| Linux x64 | AppImage、Deb |
| macOS Apple Silicon | DMG |
| macOS Intel | DMG |

1. 启动 Gmark，直接新建文档，或从“文件”菜单打开文件/文件夹。
2. 打开文件夹后，使用左侧文件树浏览工作区，使用右侧导航查看当前文档结构。
3. 打开 Markdown 后，从窗口右下角切换 Live、Source、Split 或 Preview。
4. 保存后仍然得到普通文件。需要分享 Markdown 时，可导出 HTML、PNG 或 PDF。

常用快捷键：

| 操作 | Windows / Linux | macOS |
| --- | --- | --- |
| 保存 | `Ctrl+S` | `Cmd+S` |
| 打开文件 | `Ctrl+O` | `Cmd+O` |
| 打开文件夹 | `Ctrl+Shift+O` | `Cmd+Shift+O` |
| 快速打开 | `Ctrl+P` | `Cmd+P` |
| 查找动作 | `Ctrl+Shift+A` | `Cmd+Shift+A` |
| 偏好设置 | `Ctrl+,` / `Ctrl+Alt+S` | `Cmd+,` |
| 查找 | `Ctrl+F` | `Cmd+F` |
| 替换 | `Ctrl+R` | `Cmd+R` |
| 查找下一项 / 上一项 | `F3` / `Shift+F3` | `Cmd+G` / `Cmd+Shift+G` |
| 显示行首 / 行尾 | `Home` / `End` | `Cmd+Left` / `Cmd+Right` |
| 按显示行上 / 下移动插入点 | `↑` / `↓` | `↑` / `↓` |
| 按显示行上 / 下扩展选区 | `Shift+↑` / `Shift+↓` | `Shift+↑` / `Shift+↓` |
| 移至文档开头 / 结尾 | `Ctrl+Home` / `Ctrl+End` | `Cmd+↑` / `Cmd+↓` |
| 扩展选区至文档开头 / 结尾 | `Ctrl+Shift+Home` / `Ctrl+Shift+End` | `Cmd+Shift+↑` / `Cmd+Shift+↓` |
| 上一页 / 下一页并移动插入点 | `PageUp` / `PageDown` | `PageUp` / `PageDown` |
| 上一页 / 下一页并扩展选区 | `Shift+PageUp` / `Shift+PageDown` | `Shift+PageUp` / `Shift+PageDown` |
| 选择当前文档全文 | `Ctrl+A` | `Cmd+A` |
| 复制当前行或所选行 | `Ctrl+D` | `Cmd+D` |
| 删除当前行或所选行 | `Ctrl+Y` | `Cmd+Y` |
| 上下移动当前行或所选行 | `Alt+Shift+↑` / `Alt+Shift+↓` | `Alt+Shift+↑` / `Alt+Shift+↓` |
| 格式化文档 | `Ctrl+Alt+L` | `Cmd+Alt+L` |
| 段落 / 一级至六级标题 | `Ctrl+0` / `Ctrl+1..6` | `Cmd+0` / `Cmd+1..6` |
| 循环切换 Markdown 视图（Live → Source → Split → Preview） | `Ctrl+/` | `Cmd+/` |
| 定位到 Typst 预览位置 | `Ctrl+Alt+J` | `Cmd+Alt+J` |
| 上一个 / 下一个标签页 | `Alt+Left` / `Alt+Right`（非源码视图） | `Cmd+Shift+[` / `Cmd+Shift+]` |
| 跳转到定义 | `F12` / `Ctrl+点击` | `F12` / `Cmd+点击` |
| 导航后退 / 前进（源码视图内） | `Alt+Left` / `Alt+Right` 或鼠标侧键（后退/前进） | `Alt+Left` / `Alt+Right` 或鼠标侧键（后退/前进） |
| 专注模式 / 打字机模式 | `F8` / `F9` | `F8` / `F9` |

文字选择支持单击定位、拖动选取、双击选词、三击选中段落或源码逻辑行，以及 Shift+点击扩展选区。文字链接可右键打开，也可使用 `Ctrl+点击`（macOS 为 `Cmd+点击`）；普通点击仍用于定位或选择文字。

Windows 输入法候选在确认前不会进入正文、自动保存或恢复记录；确认后可通过撤销恢复原文与选区。Live 编辑保留未修改区域的 Markdown 拼写和原文件换行格式。状态栏的行列、编码和换行格式跟随活动文档；显式换行转换支持撤销，选择格式后可直接继续编辑。保存失败会在底部状态栏提示并保留编辑内容，修复原因后可按 `Ctrl+S` 重试。

设置中的「快捷键」是只读速查表，可切换 Windows、macOS 或 Linux，按命令或键位搜索。自定义绑定可在 `~/.gmark/config/config.toml` 的 `[keybindings]` 中修改。

<details>
<summary>macOS Gatekeeper 提示</summary>

当前安装包尚未使用 Apple Developer ID 签名和公证。如果确认安装包来自本仓库的 GitHub Releases，但拖入“应用程序”后仍被 Gatekeeper 阻止，可以运行：

```bash
sudo xattr -rd com.apple.quarantine /Applications/gmark.app
```

该命令只移除 Gmark 的隔离标记，不会全局关闭 Gatekeeper。

</details>

## 数据与隐私

- 文档、设置、工作区状态与恢复数据默认保存在本机（应用数据位于 `~/.gmark/`）。
- 使用 Gmark 不需要账号，也不需要把文档上传到云端。
- 文档中引用的 HTTP(S) 图片会在渲染时联网获取；请求不会携带 Cookie、Authorization 或 Referer，并受超时、重定向、并发和 20 MiB 响应上限保护。
- 其他网络链接由用户主动打开；危险 URL 协议只保留源码并显示为不支持。应用也可按偏好设置检查更新。
- 恢复功能用于处理意外退出，不替代版本控制和长期备份。

## 从源码构建

准备 Rust 1.100.0（由 `rust-toolchain.toml` 锁定）和当前平台的 GPUI 构建依赖，然后运行：

```text
cargo build --release --locked
```

常用质量与测试命令：

```text
cargo run -p xtask -- quality
cargo check --workspace --all-targets --all-features --locked
cargo test --workspace --all-features --locked -j 2 -- --test-threads=2
```

本地英文拼写检查默认使用内置的零 ML 精简词典（不编入 `harper-core` / `burn` ML 栈）。如需启用 Harper 后端，可为 `gmark-plugin-markdown` 显式开启可选 feature `spellcheck-harper`（`-p gmark-plugin-markdown --features spellcheck-harper`）。

原子文件 IO、国际化、Ed25519 更新验签与按分片空闲超时的断点续传下载、回收站、主题令牌及工作台 UI 原语均通过按需 feature（`default-features = false`）复用共享基础库 [`gpui-kong`](../../../gpui-kong/README.md)。

可执行文件默认位于 `target/release`。命令行可接收一个或多个文件或文件夹路径，支持 `--help`、`--version` 和 `--detach`。从源码运行 PDF 阅读器时，可用 `GMARK_PDFIUM_PATH` 指定 PDFium 动态库。平台依赖和打包步骤见 [构建工作流](.github/workflows/build-release.yml)。

## 反馈与许可

问题与建议请提交到 [GitHub Issues](https://github.com/kongweiguang/gmark/issues)，并附上操作系统、Gmark 版本、复现步骤和可公开的示例文档。请勿上传包含隐私或机密信息的原始文件。

Gmark 以 GNU General Public License v3.0 or later（GPL-3.0-or-later）授权。

本项目参考了 Velotype 的部分实现。
