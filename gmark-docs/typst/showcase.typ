// @author kongweiguang

#let ink = rgb("#1d1f23")
#let ink-strong = rgb("#111317")
#let muted = rgb("#5c6470")
#let accent = rgb("#1d5fc8")
#let border = rgb("#d8dee6")
#let surface = rgb("#f5f7fa")
#let zebra = rgb("#fafbfc")

// 使用 Typst 0.15 内置嵌入字体并开启系统字体自动回退（fallback: true），
// 在 Windows / macOS / Linux 上均可零告警渲染中英文与等宽代码。
#let body-font = "Libertinus Serif"
#let mono-font = "DejaVu Sans Mono"

#set document(
  title: "GMark Typst 排版与导出示例 / Typst Showcase",
  author: "GMark",
)

#set page(
  paper: "a4",
  margin: (x: 19mm, top: 20mm, bottom: 18mm),
  fill: white,
  header: context {
    if counter(page).get().first() > 1 {
      set text(size: 8.5pt, fill: muted)
      grid(
        columns: (1fr, auto),
        align: (left, right),
        [GMark Typst 排版示例 / Offline Typst Showcase],
        [Pure Built-in Typst 0.15],
      )
      v(-4pt)
      line(length: 100%, stroke: 0.45pt + border)
    }
  },
  footer: context {
    set text(size: 8.5pt, fill: muted)
    line(length: 100%, stroke: 0.45pt + border)
    v(-4pt)
    grid(
      columns: (1fr, auto),
      align: (left, right),
      [离线自包含样板 · 零外部包依赖],
      [第 #counter(page).display("1 / 1", both: true) 页],
    )
  },
)

#set text(
  font: body-font,
  fallback: true,
  size: 10pt,
  fill: ink,
  lang: "zh",
  region: "cn",
)

#set par(
  leading: 0.66em,
  spacing: 0.78em,
  justify: false,
)

#set heading(numbering: "1.1", outlined: true, bookmarked: true)

#show heading.where(level: 1): it => block(
  above: 1.15em,
  below: 0.55em,
  sticky: true,
  {
    set text(size: 13.8pt, weight: "bold", fill: ink-strong)
    it
    v(-4pt)
    line(length: 100%, stroke: 0.6pt + border)
  },
)

#show heading.where(level: 2): it => block(
  above: 0.95em,
  below: 0.45em,
  sticky: true,
  text(size: 11.4pt, weight: "bold", fill: ink-strong, it),
)

#show heading.where(level: 3): it => block(
  above: 0.8em,
  below: 0.35em,
  sticky: true,
  text(size: 10.2pt, weight: "bold", fill: accent, it),
)

#show raw.where(block: false): it => box(
  fill: surface,
  stroke: 0.4pt + border,
  inset: (x: 3.5pt, y: 1.2pt),
  outset: (y: 1pt),
  radius: 2.5pt,
  text(font: mono-font, fallback: true, size: 8.8pt, fill: ink-strong, it),
)

#show raw.where(block: true): it => block(
  width: 100%,
  breakable: true,
  fill: surface,
  stroke: 0.6pt + border,
  radius: 4pt,
  inset: (x: 10pt, y: 8pt),
  above: 0.7em,
  below: 0.85em,
  text(font: mono-font, fallback: true, size: 8.6pt, fill: ink-strong, it),
)

#let callout(
  title: "说明 / Note",
  accent-color: rgb("#2563eb"),
  bg-color: rgb("#f0f6ff"),
  body,
) = block(
  width: 100%,
  breakable: true,
  fill: bg-color,
  stroke: (left: 3.2pt + accent-color, rest: 0.5pt + border),
  radius: (right: 4pt),
  inset: (left: 11pt, right: 10pt, y: 8pt),
  above: 0.7em,
  below: 0.85em,
)[
  #text(weight: "bold", size: 9.5pt, fill: accent-color, title)
  #v(3pt)
  #body
]

// 文档题头卡片（不纳入编号目录，保持大纲层级干净）
#block(
  width: 100%,
  fill: surface,
  stroke: (left: 4pt + accent, rest: 0.6pt + border),
  radius: (right: 5pt),
  inset: (x: 14pt, y: 12pt),
  below: 1em,
)[
  #text(size: 18pt, weight: "bold", fill: ink-strong)[
    GMark Typst 排版与导出示例
  ]
  #v(2pt)
  #text(size: 10.5pt, fill: muted)[
    Offline Bilingual Typography, Math, Tables, Code & Multi-Page Layout Showcase
  ]
  #v(6pt)
  #grid(
    columns: (auto, auto, auto),
    column-gutter: 14pt,
    text(size: 8.6pt, fill: muted)[*引擎：*内置纯 Rust Typst 0.15.1],
    text(size: 8.6pt, fill: muted)[*模式：*Source / Split / Preview],
    text(size: 8.6pt, fill: muted)[*导出：*PDF · PNG · SVG · Markdown],
  )
]

#block(
  width: 100%,
  fill: zebra,
  stroke: 0.5pt + border,
  radius: 4pt,
  inset: (x: 12pt, y: 9pt),
  below: 0.9em,
)[
  #outline(title: text(size: 10.5pt, weight: "bold", fill: ink-strong)[目录 / Contents], indent: 1.4em, depth: 2)
]

= 双语排版与文档结构 / Bilingual Typography

== 中英文混排与强调 / Mixed CJK-Latin Flow

GMark 内置纯 Rust Typst 排版引擎，无需安装外部 CLI 或下载网络包即可在本地完成毫秒级增量编译与矢量导出。本样板仅使用 Typst 0.15.1 内置语法，涵盖 *粗体强调*、_斜体注释_、`inline_code` 行内代码以及多级标题结构，适合直接观察中英文混排的字重对比、行距节奏与分页效果。

In split editing mode (`Split`), edits on the left incrementally refresh the compiled preview on the right while preserving the last valid frame if an intermediate keystroke introduces a syntax error.

== 提示框与语义分层 / Styled Callouts

#callout(
  title: "说明 / Offline Sandbox Note",
  accent-color: rgb("#2563eb"),
  bg-color: rgb("#f0f6ff"),
)[
  GMark 的 Typst 世界（`TypstWorldMode::WorkspaceFile`）严格运行在离线沙箱内：仅允许读取当前工作区根目录之内的普通文件，自动拒绝 `..` 路径逃逸、符号链接与重解析点，也不会在后台静默访问网络拉取 `@preview/*` 远程包。
]

=== 三级标题与 PDF 书签 / Deep Outline & Bookmarks

所有启用 `outlined: true` 与 `bookmarked: true` 的多级标题都会同步进入两个入口：一是编辑器侧栏的文档大纲（支持直接跳转到目标页和源码行），二是导出 PDF 时自动生成的 `/Outlines` 书签树。

= 数学公式与科技排版 / Mathematical Typesetting

Typst 原生支持流畅的数学语法。行内公式例如时间复杂度 $cal(O)(n log n)$、质能方程 $E = m c^2$ 以及麦克斯韦高斯定律 $nabla dot bold(E) = rho / epsilon_0$，都能与中文正文自然对齐。

块级公式适合展示积分、多行对齐推导与矩阵运算：

$ integral_(-infinity)^(infinity) e^(-x^2) dif x = sqrt(pi) $

$ hat(f)(xi) &= integral_(-infinity)^(infinity) f(t) e^(-2 pi i xi t) dif t \
  f(t) &= integral_(-infinity)^(infinity) hat(f)(xi) e^(2 pi i xi t) dif xi $

$ bold(A) = mat(2, 0, 1; 0, 3, -1; 1, -1, 4), quad det(bold(A)) = 19, quad sum_(k=1)^(n) k = (n(n + 1)) / 2 $

= 结构化表格与代码块 / Tables & Code Blocks

== 导出能力对比 / Export Capabilities Overview

下表总结了 GMark 中 Markdown 与原生 `.typ` 文档在视图模式与导出目标上的分工：

#block(above: 0.6em, below: 0.9em)[
  #set text(size: 9.2pt)
  #table(
    columns: (1.05fr, 1.25fr, 1.35fr, 1.45fr),
    inset: (x: 8pt, y: 6pt),
    stroke: (x, y) => (
      top: if y == 0 { 1pt + ink-strong } else if y == 1 { 0.8pt + border } else { 0.4pt + border },
      bottom: 0.5pt + border,
      left: none,
      right: none,
    ),
    fill: (x, y) => if y == 0 { surface } else if calc.odd(y) { white } else { zebra },
    align: (left, left, left, left),
    table.header(
      [*文档格式*],
      [*默认视图模式*],
      [*整文档导出目标*],
      [*说明 / Notes*],
    ),
    [Markdown (`.md`)],
    [Live / Split / Source / Preview],
    [HTML · PDF · PNG · Typst (`.typ`)],
    [PDF/PNG 默认使用内置 Typst 引擎，可按需切换浏览器后端],
    [Typst (`.typ`)],
    [Source / Split (默认) / Preview],
    [PDF · PNG · SVG · Markdown (`.md`)],
    [多页 SVG 按 `<stem>-1.svg` 序列落盘；支持 CST 无正则转回可编辑 GFM Markdown],
    [选区导出],
    [各文本/排版视图通用],
    [`.html` / `.md` / `.txt`],
    [无选区时明确提示，绝不静默导出全文],
  )
]

== 语法高亮代码块 / Syntax-Highlighted Code

Typst 内置语法高亮，支持直接渲染 Rust 与 Typst 代码片段：

```rust
// 使用离线工作区沙箱编译 Typst 文档并导出 PDF
use gmark_typst::{TypstWorldMode, compile_document, export_pdf};

pub fn build_pdf(source: &str) -> Result<Vec<u8>, String> {
    let result = compile_document(source, TypstWorldMode::offline_empty());
    let doc = result.document.ok_or_else(|| "compilation failed".to_owned())?;
    export_pdf(&doc).map_err(|err| err.to_string())
}
```

```typst
// 自定义提示卡片辅助函数，无需任何外部包
#let badge(label) = box(
  fill: rgb("#eef2ff"),
  inset: (x: 5pt, y: 2pt),
  radius: 3pt,
  text(size: 8.5pt, weight: "bold", fill: rgb("#1d5fc8"), label),
)
```

= 多页布局与双向定位 / Multi-Page Preview & Sync

本样板刻意划分为两页，便于在同一份文档中验证以下桌面交互与导出链路：

- *增量预览与跨标签影子同步*：在 `Split` 模式下修改任意段落，未变化页面可按内容哈希复用；同工作区内修改被 `#include` / `#import` 引用的未保存子 `.typ` 标签页无需先落盘即可实时刷新预览与导出，并自动加载 `<workspace>/fonts` 项目本地字体；语法错误时右侧保留上一帧有效预览，状态栏与诊断抽屉支持点击直达错误行列。
- *双向精准定位（源码 ↔ 预览）*：点击文档侧栏大纲或预览页面文字可反向跳回源码行列；执行「定位到预览位置」可从源码光标正向滚动到目标页并展示柔和强调高亮带，自动区分正文标题与前置 `#outline()` 目录副本。
- *主题跟随护眼与多格式离线导出*：默认开启「跟随应用主题」预览外观，深色主题下自动切换护眼暗炭纸面且零重编译，也可在设置中固定为纯净白纸校对印刷色；导出的 PDF（含 `/Outlines` 书签）、PNG（连续长图 + OOM 自动降采样）、SVG（多页序列 `showcase-1.svg`、`showcase-2.svg`）与 Markdown（`.md`）始终忠实保留文档原始语义与配色。

#callout(
  title: "提示 / Quick Verification Tip",
  accent-color: rgb("#15803d"),
  bg-color: rgb("#effaf3"),
)[
  若编辑区处于深色主题，Markdown 导出仍默认采用白底纸张浅色配色以保证打印可读性（可在设置中开启跟随编辑器主题）；原生 `.typ` 文档的实时预览默认跟随深浅主题护眼显示，导出结果则始终忠实遵循文档自身的 `#set page(fill: ...)` 与配色定义。
]
