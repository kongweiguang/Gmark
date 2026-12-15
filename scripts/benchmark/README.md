<!-- @author kongweiguang -->

# 编辑器交互基准脚本

任务 1.1 的可复测入口。基线证据位于工作区本地 `.updeng/evidence/editor-performance/`（该目录被 Git 忽略，README 不创建指向它的链接）。

## 文件

| 文件 | 用途 |
| --- | --- |
| `generate_editor_fixtures.py` | 生成确定性的 10 KB–1 GB 与 1k/100k 行混合 Markdown 数据，并附带 1k/100k 普通长短交替段落数据（plain-1k-lines.md / plain-100k-lines.md），写出 manifest/hash |
| `GMarkBenchDriver.cs` | 私有 Windows 桌面启动、隔离环境、Win32 消息输入、异步 stderr trace、进程资源采样 |
| `GMarkBenchCommon.ps1` | profile 所有权/安全清理、唯一 DLL 路径、汇总统计与失败样本分离（可独立自检） |
| `test-bench-common.ps1` | 不启动桌面、不调用 cargo 的临时目录单元自检 |
| `recompute-bench-summary.ps1` | 从既有 `raw-samples.jsonl` 重算汇总，不修改原始数据 |
| `../benchmark-editor-performance.ps1` | 统一场景入口：startup/open/typing/typing_plain/proof_plain/modes/scroll/ime/drag/resize_split/paged/tabs/multipane/reclaim |

## 运行

```powershell
# 数据默认生成到 %TEMP%\gm-165956\bench\fixtures
python scripts/benchmark/generate_editor_fixtures.py --out "$env:TEMP\gm-165956\bench\fixtures"

# 真实 Release 应用；OutputDirectory 必须不存在或为空目录，拒绝混样和复用
pwsh -NoProfile -File scripts/benchmark-editor-performance.ps1 `
  -Executable .\target\release\gmark.exe `
  -OutputDirectory "$env:TEMP\gm-165956\bench\runs\candidate-new" `
  -Only startup,open,typing,modes,scroll,ime,drag,resize_split,paged,tabs,multipane,reclaim

# 普通段落精确目标行 + 混排/大文件稳态多样本 + 多窗格对照（临时目录固定，输出目录每次新建）
$bench = Join-Path $env:TEMP 'gm-165956\bench'
python scripts/benchmark/generate_editor_fixtures.py --out "$bench\fixtures" --skip-gigabyte
pwsh -NoProfile -File scripts/benchmark-editor-performance.ps1 `
  -Executable .\target\release\gmark.exe `
  -FixtureDirectory "$bench\fixtures" `
  -OutputDirectory (Join-Path $bench ("runs\smoke-" + (Get-Date -Format 'yyyyMMddTHHmmss'))) `
  -Only typing,typing_plain,proof_plain,multipane `
  -FixtureFilter mixed-5mb.md,plain-1k-lines.md,plain-100k-lines.md `
  -LargeDocTypingSamples 11

# 不启动应用的小型隔离自检（只读临时沙箱，不启动 GMark/cargo，不接触真实数据）
pwsh -NoProfile -File scripts/benchmark/test-bench-common.ps1

# 仅从既有 raw-samples 重算 summary（不改 raw）
$runs = "$env:TEMP\gm-165956\bench\runs\baseline-startup,$env:TEMP\gm-165956\bench\runs\baseline-open-small"
pwsh -NoProfile -File scripts/benchmark/recompute-bench-summary.ps1 `
  -RunDirectory $runs `
  -FixtureManifestPath "$env:TEMP\gm-165956\bench\fixtures\manifest.json" `
  -BaselineBuildPath .\.updeng\evidence\editor-performance\baseline-build.json `
  -OutputPath .\.updeng\evidence\editor-performance\baseline-summary.json `
  -InvalidSamplesPath .\.updeng\evidence\editor-performance\baseline-invalid-samples.json
```

`recompute-bench-summary.ps1` 的 `-RunDirectory` 接受含 `raw-samples.jsonl` 的一个或多个目录（数组形式或逗号分隔字符串）；脚本在读取与写盘前后校验 raw 文件 SHA-256。

## 参数

| 参数 | 默认值 | 说明 |
| --- | --- | --- |
| `-Executable` | 必填 | 锁定的 Release 可执行文件绝对路径或相对路径 |
| `-OutputDirectory` | `bench\runs\<Label>-<UTC时间>` | 必须不存在或为空目录；拒绝非空复用、文件目标和 symlink/junction |
| `-FixtureDirectory` | `bench\fixtures` | fixture manifest 与数据目录 |
| `-Label` | `run` | 输出元数据标签 |
| `-StartupSamples` | `10` | 冷/热启动每个场景的样本数，正数 |
| `-OpenSamples` | `3` | 打开场景采样上限；大文件按脚本自适应降为 1 |
| `-TypingSamples` | `10` | 混合输入场景采样上限；大文件按原自适应规则降低 |
| `-LargeDocTypingSamples` | `0` | 0 保留原自适应（大文件 n=1）；设为 11 时 5MB/10MB/100k 的 head/mid/end 固定采 11 个真实样本（首键 1 + 稳态 10，不因首样慢而降样） |
| `-PlainTypingSamples` | `11` | 普通段落 typing_plain 每组固定样本数（默认首键 1 + 稳态 10；proof_plain 不重复计时只验证目标行） |
| `-TypingTimeoutMs` | `12000` | 每个输入样本等待 trace 的超时，正数；超时记为 timeout |
| `-TypingLocations` | `head,mid,end` | 逗号分隔或数组；可选 `head`/`mid`/`end`，用于筛选额外位置；`head` 始终采集 |
| `-ModeSwitchSamples` | `5` | 四视图切换循环次数 |
| `-ScrollSamples` | `3` | 滚轮外部观测次数 |
| `-Only` | `all` | 逗号分隔或数组；可选 `all` 或场景名 `startup`/`open`/`typing`/`typing_plain`/`proof_plain`/`modes`/`scroll`/`ime`/`drag`/`resize_split`/`paged`/`tabs`/`multipane`/`reclaim` |
| `-FixtureFilter` | 空（全部） | 逗号分隔或数组，仅运行指定 fixture 名称 |
| `-GenerateFixtures` | 关 | 运行前重新生成 fixture |
| `-IncludeGigabyte` | 关 | 包含 1 GB fixture（Paged/open 场景） |
| `-KeepProfiles` | 关 | 保留本次 owned profile 并在 summary 的 `kept_profiles` 记录；不删除已保留目录 |

## 生命周期与安全清理

- 每次运行生成唯一 `RunId`；profile 名为 12 位十六进制（短于 Windows AF_UNIX 107 字节限制），使用不带 `-Force` 的独占创建；已存在目录不会被复用或覆盖。
- 所有 profile 都在本次运行的内存所有权表中注册（路径 + `RunId`）；只有已注册、位于 `BenchRoot\p` 且实际绝对路径在系统临时目录内的目标才能释放。
- 释放前拒绝：unowned、越界路径、profile 根目录本身、无效名称、缺失/非目录目标、目标或祖先/子树中的 junction/symlink；删除使用 `-ErrorAction Stop`，不吞错，删除后验证路径消失。
- profile 树内的 reparse point 通过 `GetFileInformationByHandleEx(FileAttributeTagInfo)`（带 `FILE_FLAG_OPEN_REPARSE_POINT`）读取真实 tag：仅放行非目录的 `IO_REPARSE_TAG_AF_UNIX`（`0x80000023`）socket 文件，所有 symlink、目录联接、其他未知 tag 及 tag 查询失败仍拒绝；判定不依赖文件名白名单，祖先链检查仍拒绝任何 reparse point。
- 冷启动每个样本独立 profile 并在样本 finally 释放；暖启动整个场景共享一个 owned profile，在所有样本后只释放一次；`warmup`、版本探测和场景异常也通过同一所有权路径清理。顶层 finally 会汇总并抛出任何残留清理错误。
- `-KeepProfiles` 不删除 profile，而是标记 kept 并保留到运行结束；`kept_profiles` 写入 `summary.json` 便于手动清理。下次运行不会复用这些目录。
- 编译出的 `GMarkBenchDriver-<RunId>.dll` 使用每次运行唯一路径，不删除或覆盖固定名称 DLL，避免并行运行互删。

## 普通段落、混排与首键分离

- 混排 fixture 的周期为 41 行，普通段落起始行偏移为 5；`typing` 的 mid/end 通过 GoToLine 跳转到该偏移行后点击视口中心，保留 D12/PERF13 的混排对照口径。
- `typing` 的 `head` 是初始视口点击（0.25w, 0.28h）：在当前混排渲染中落在 **H2 标题区域（## 小节）**，不是普通段落行，也不能用“文首普通段落”解释该组；该组边界已在 meta 记录中显式说明。
- 需要普通段落首/中/尾实际行号时使用独立的 `typing_plain` 与 `proof_plain`：fixture 为全普通长短交替段落（`plain-1k-lines.md` 500 段/1000 行/38,639 B，目标行 1/501/999；`plain-100k-lines.md` 50,000 段/100,000 行/3,963,889 B，目标行 1/50001/99999），不含表格、标题、列表、公式或代码。
- `typing_plain` 与 `typing` 共用同一公开 `GMARK_PERF_TRACE` 的 `typing_to_gpui_text_paint` 边界与 `Measure-TypingSequence`；GoToLine 等 3000 ms 后 head/mid 点击顶部可见行 0.17h、end 点击底部可见行 0.93h，记录 `target_line`、`caret_line_observed`/`caret_verified`（AccessKit 未暴露状态栏光标时为 null，以 proof 为准）。
- `proof_plain` 不测时延：同一目标行跳转后输入唯一步骤 marker，经真实 Save 按钮保存隔离副本，按目标源码行逐行回读，要求 `marker_line_observed == target_line`、`marker_on_target_line=true`、`off_target_marker_count=0`、`line_count_unchanged=true`、`inserted_readback=true`；这是普通段落实际行号证据。
- 输入样本记录 `sample_index`、`typing_phase`（首键 `first` 与后续 `steady`）以及 trace 完成后的进程 `rss_bytes`/`private_bytes`/`handles`/`threads`/`cpu_seconds`；首键 n=1 单独列出，不能当作稳定 p95 或稳定稳态分布。

## 多窗格菜单定位

- `multipane` 优先按 AccessKit 可访问菜单目标定位（`视图`/`View` → `向右拆分`/`Split Right`，支持 InvokePattern 或元素中心点击）。
- 若可访问菜单目标不可用（当前体验版菜单栏未暴露在 UIA 名称树），按顺序尝试并验证两套回退：旧基线物理坐标 `(270,27)→(289,165)` 与 D12/PERF13 校准的新候选坐标 `(277,27)→(300,210)`（Stage 3 新增 Compare Files 后 Split Right 下移）。验证要求帧哈希变化、模式稳定，并有 UIA `Live rendered view` 节点或共享文档状态标记；每次失败尝试发送 Esc 清理误开的弹层/对话框。若旧坐标在新候选上误触视图模式切换（Live→Source），脚本会切回 Live 后再试下一套坐标，避免污染后续输入测量；成功策略写入 `split_right` 的 notes/metrics（BENCH14b 当前 V12 实测为 `calibrated_candidate_coords`），基线与新版本均可复测。

## 汇总口径

- `summary.json`（schema 2）仅把 `status=ok` 记录的数值计入分位数；`meta`（完成计数/旧版完成标记）、`timeout`、`failed`、`error` 均不进入成功耗时分位数。
- **P95 稳定性**：`p50/p95/p99` 仍是实际 n 的最近秩描述值（兼容旧数据与旧消费者）；每个指标新增 `p95_stable`（仅 n≥10 为 true）与 `p95_note`，顶层新增 `p95_stable_min_samples=10` 与 `p95_policy`。**n=1 的 p95=max 只是单次描述值，不得报告为稳定 P95 或用于目标达标结论**；只有 `p95_stable=true`（n≥10）才可用于 P95 目标判断。旧 raw/summary 仍可读取与重算；`recompute-bench-summary.ps1` 会按新字段重算，不修改 raw。
- 每组同时记录 `total_records`、`ok`、`meta`、`invalid`、`timeout`、`failed`、`error`、`other`、`ok_with_numeric_metrics` 及 `metrics.n`；写出前检查状态计数、总数、invalid 明细和 `metrics.n <= ok`。
- 非 ok 样本独立写入 `invalid-samples.json`，并在 `summary.json` 的 `invalid_samples` 中保留；包含 `run`（重算时）、场景、组、fixture、位置、status、notes、boundary、metrics。
- `recompute-bench-summary.ps1` 读取既有 raw 文件并在写入前后校验 SHA-256，原始数据不修改。

## 约束

- 只在 `CreateDesktopW` 私有桌面启动真实应用；不切前台、不读剪贴板、不使用 `SendInput`、不访问用户文档。
- 新增 plain fixture 由 `generate_editor_fixtures.py` 写入同一临时 fixture 目录并追加到 manifest；旧 manifest 缺少 plain fixture 时，原 mixed 场景、`startup/open/typing/...` 仍可复测，`all` 会跳过 plain 场景，显式请求 `typing_plain`/`proof_plain` 会明确提示重生成 fixture。
- `test-bench-common.ps1` 只验证临时沙箱、所有权清理与 summary 统计口径（含 P95 稳定性），不启动桌面、不调用 cargo。
- 每个 profile 的 `GMARK_UI_CHECK_ROOT` 与 `TEMP/TMP` 都在临时目录，profile 目录保持短路径以避开 Windows AF_UNIX 107 字节限制。
- 大文件样本很少，`summary.json` 的 n/p50/p95/p99 只是实际样本统计；`p95_stable=false`（n<10，尤其 n=1 的 p95=max）不得当作稳定 P95 结论；未运行的场景不会补齐；超时和失败样本独立报告。
- `typing` 的 `elapsed_ms` 来自 `GMARK_PERF_TRACE` 的 GPUI 文字 paint 边界，不是系统 present；Source/Paged 当前没有该 trace。
- `PrintWindow` 哈希/截图用于可见状态验证，包含截获开销，不能当作帧呈现耗时。
- 未使用真实 IME 候选的输入法场景只记录消息级 synthetic 探针；真实 IME 需活动输入桌面或在应用内加可测试的输入适配。
