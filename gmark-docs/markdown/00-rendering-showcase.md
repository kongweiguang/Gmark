---
title: Gmark 渲染总览
tags:
  - markdown
  - gfm
---

<!-- @author kongweiguang -->

# Gmark 渲染总览

这是一页用于快速观察 Gmark 渲染效果的混合样板。它把常见的行内格式、块结构、资源、公式、Mermaid 和安全 HTML 放在同一份普通 Markdown 中。

## 1. 标题、段落与行内格式

Gmark 支持从一级到六级标题，并保留原始 Markdown 源码。普通段落可以混合 **粗体**、*斜体*、***粗斜体***、~~删除线~~、==高亮标记==、<u>下划线</u>、上标 x^2^、下标 H~2~O、`inline code` 和 [普通链接](https://example.com)。

扩展行内语法示例：==重点结论== 会在正文与导出中保持语义高亮，化学式 H~2~O 与幂次 x^2^ 保持紧凑行高；行内代码 `==not highlight==` 与转义 \==literal== 不会误触发高亮。

行内数学公式适合短表达式，例如 $E = mc^2$、$S = \pi r^2$ 和 $y = \beta_0 + \beta_1x + \varepsilon$。

这一段演示硬换行：行尾的反斜杠会让下一句从新行开始。\
这是硬换行后的文本；单纯的换行则会按普通段落规则处理。

转义字符不会被当成 Markdown 标记：\*字面星号\*、\_字面下划线\_、\`字面反引号\`、\!\[字面图片](./not-an-image.svg)。

### 三级标题

#### 四级标题

##### 五级标题

###### 六级标题

## 2. 图片、链接与资源

标准 Markdown 图片使用本地相对路径：

![Gmark 图标](../../assets/icon/gmark-icon-256.png "Gmark icon")

本地 SVG 使用同一套标准图片语法；Gmark 会在目标布局和内存预算内安全光栅化：

![Gmark SVG 渲染样本](../data/svg/sample.svg "本地 SVG 图片")

本地资源与附件同样使用标准 Markdown 链接，无需专有语法标记，例如直接引用示例配置文件：

[查看示例配置](../../assets/custom-language.example.jsonc)

普通段落中的行内图片 ![Gmark 图标](../../assets/icon/gmark-icon-32.png) 与透明 SVG ![透明 SVG](../data/svg/transparent.svg) 会随正文同一行排版，也可组合成可点击的徽章链接：[![Gmark 仓库](../../assets/icon/gmark-icon.svg)](https://github.com/kongweiguang/gmark) [![SVG 样本](../data/svg/sample.svg)](https://github.com/kongweiguang/gmark)。

- 列表中的行内图标 ![Gmark 图标](../../assets/icon/gmark-icon-32.png) 可与 ==重点标注== 及文字自然混排。
- 链接包图徽章 [![Gmark SVG 徽章](../data/svg/sample.svg)](https://github.com/kongweiguang/gmark) 保持行内高度并支持点击跳转。

除了尖括号自动链接 <https://github.com/kongweiguang/gmark> 和 <mailto:hello@example.com>，也支持 GFM 裸 URL 自动链接：
直接访问 https://github.com/kongweiguang/gmark 或本地调试地址 http://localhost:3000/docs。无协议短域名支持 www.example.com/gmark-demo，带成对括号的地址（例如 https://en.wikipedia.org/wiki/Rust_(programming_language) 与 https://example.com/api/{v1}/items）也不会把末尾中文括号或句号并入链接。

跨文档相对链接可直接打开目标页面或定位中文标题锚点：[代码示例](./02-code.md)、[行内代码](./02-code.md#行内代码)、[链式法则推导](./03-math.md#链式法则推导) 和 [Mermaid 时序图](./04-mermaid.md#时序图)。

## 3. 列表与任务

无序列表可以嵌套：

- 写作
  - 标题与段落
  - 链接与图片
- 计算
  - 行内公式
  - 块公式
- 图表
  - Mermaid 流程图
  - Mermaid 时序图

有序列表保留起始编号：

3. 先观察源码
4. 再切换到 Live 或 Preview
5. 最后检查导出结果

任务列表适合记录一个 Demo 的检查状态：

- [x] 标题和段落
- [x] 表格与任务列表
- [ ] 深色主题下检查公式与 Mermaid 统一配色
- [ ] 窄窗口下检查 Mermaid 大图缩放弹窗、SVG 图片与离线 Typst PDF 导出

## 4. 引用与 Callout

普通引用可以包含格式：

> 好的渲染样板既展示能力，也保留足够简单的源码。
>
> —— Gmark 文档笔记

Gmark 使用 GFM 风格的 Callout：

> [!NOTE]
> 这是一个 Note，适合补充背景信息。

> [!TIP]
> 这是一个 Tip，适合给出简短的操作建议。

> [!IMPORTANT]
> 这是一个 Important，适合标记必须注意的约束。

> [!WARNING]
> 这是一个 Warning，适合提示可能的风险。

> [!CAUTION]
> 这是一个 Caution，适合提醒谨慎操作。

## 5. 表格

表格支持对齐、行内格式和链接：

| 特性 | 示例 | 适用场景 |
| :--- | :---: | ---: |
| 文本 | **粗体** | 说明内容 |
| 代码 | `cargo test` | 命令与路径 |
| 链接 | [Gmark](https://github.com/kongweiguang/gmark) | 相关项目 |
| 状态 | ✅ / ⏳ | 进度速查 |

## 6. 代码、公式与图表

```rust
fn render_status(name: &str, ready: bool) -> String {
    let status = if ready { "ready" } else { "pending" };
    format!("{name}: {status}")
}
```

块公式适合独立展示结论：

$$
\int_{0}^{1} x^2\,dx = \frac{1}{3}
$$

```mermaid
flowchart TD
    A[打开 Markdown] --> B{语法是否受支持}
    B -->|是| C[渲染内容]
    B -->|否| D[保留源码并提示]
    C --> E[检查 Live / Preview]
```

## 7. 脚注、HTML 与注释

脚注适合放置不打断正文的补充说明[^gmark]。同一个脚注可以在文档中重复引用[^gmark]。

<details>
<summary>点击查看安全 HTML 示例</summary>

<p><mark>mark</mark> 可以强调一小段文字，<kbd>Ctrl</kbd> + <kbd>S</kbd> 表示保存。</p>

<p><u>下划线</u>、<del>删除内容</del> 和 <small>辅助说明</small> 都属于受限的语义 HTML。</p>

</details>

<!-- 这条注释只存在于源码中，不应出现在渲染正文。 -->

[^gmark]: Gmark 的脚注定义会保留在源文件中，并在渲染时与引用关联。

## 8. 混合内容检查清单

> [!IMPORTANT]
> 下面这段把多个元素放在一起，适合在不同主题和窗口宽度下观察：
>
> - **重点**：一段强调文本
> - `命令`：一段行内代码
> - [链接](https://example.com)：一个可点击链接
> - ~~旧内容~~：删除线
>
> | 项目 | 状态 |
> | --- | --- |
> | 公式 | $a^2 + b^2 = c^2$ |
> | 图表 | Mermaid |
>
结束后可以打开 [基础 Markdown 与组合排版](./01-markdown-basics.md) 继续查看更完整的块级组合。
