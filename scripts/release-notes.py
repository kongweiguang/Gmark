#!/usr/bin/env python3
# @author kongweiguang
"""按约定式提交生成 Gmark 发布说明的新功能、改进与修复分节。

发布说明由真实提交历史生成，避免手工拼接的类别和条目与交付内容脱节。分类只读取
提交标题，不读取可能包含内部排查细节的提交正文；只有发布页需要的人类可读摘要
进入公开正文。
"""

from __future__ import annotations

import argparse
import re
import subprocess
import sys
from pathlib import Path


# Section order also decides the public page reading order: new capabilities first, then improvements and fixes.
SECTION_ORDER = ("新功能", "改进", "修复")

# Mapping from conventional commit types to sections. chore and release only record version prep and repo chores; reader-relevant
# changes live in other types. GMark history actually used polish improvement commits, so classify them explicitly as improvements to avoid
# misjudging user-visible optimizations as unknown types and silently dropping them.
CATEGORY_BY_TYPE = {
    "feat": "新功能",
    "fix": "修复",
    "perf": "改进",
    "refactor": "改进",
    "docs": "改进",
    "build": "改进",
    "test": "改进",
    "ci": "改进",
    "style": "改进",
    "revert": "改进",
    "polish": "改进",
}

# Matches "type(scope)!: summary". Scope and breaking markers carry no extra information for release page readers, so only the summary is kept.
SUBJECT_PATTERN = re.compile(
    r"^(?P<type>[a-z]+)(?:\([^)]*\))?!?:\s*(?P<summary>\S.*)$"
)

# Titles not matching conventional commits cannot be typed; file them as improvements so real changes are not silently dropped.
FALLBACK_SECTION = "改进"

DOWNLOAD_ITEMS = (
    "Windows x64：运行 Setup EXE。",
    "macOS：打开 DMG，将 Gmark 拖入“应用程序”（Applications）。",
    "Linux x64：使用 AppImage，或安装 DEB。",
)

# Gmark's updater, unsigned installers, and license restrictions differ from Kerminal's, so its own boundaries must be kept;
# the sibling project's download or data-migration copy must not be reused directly.
STABLE_NOTICE_ITEMS = (
    "Gmark 在开始更新前会校验签名更新清单和安装包哈希。",
    "Windows 安装包当前未签名，可能触发 SmartScreen；macOS 构建未签名，首次打开需在“隐私与安全性”中手动允许。",
    "低于 updater-v2 修复版本的客户端无法通过自动更新修复：选择更新后请按提示正常关闭 Gmark，或手动运行一次下载的系统安装包。",
    "从修复版本开始支持完整自动重启与安装；采用 Velopack 布局的版本按其生命周期安装并重启，Gmark 在交接前仍会校验签名发布指针、文件大小和 SHA-256。",
    "下载后可使用发布资产中的 checksums-gmark-installers.txt 校验安装包。",
    "Gmark 以 GPL-3.0-or-later 开源。",
)

# Pre-release packages validate install and update flows; the stable version's auto-update promise must not be applied to them, avoiding misleading users.
PRERELEASE_NOTICE_ITEMS = (
    "这是预发布测试版，仅用于验证安装与更新流程；升级前请备份重要文档。",
    "Gmark 在开始更新前会校验签名更新清单和安装包哈希。",
    "Windows 安装包当前未签名，可能触发 SmartScreen；macOS 构建未签名，首次打开需在“隐私与安全性”中手动允许。",
    "下载后可使用发布资产中的 checksums-gmark-installers.txt 校验安装包。",
    "Gmark 以 GPL-3.0-or-later 开源。",
)

def classify(subject: str) -> tuple[str, str] | None:
    """把单条提交标题映射为（分节，说明）；返回 None 表示不进入发布说明。

    只读取标题而不读取提交正文，因为正文常带内部排查和测试过程，不适合直接公开。
    返回说明时去掉类型与 scope 前缀，让分节条目读起来是一句面向用户的完整变化。
    """
    subject = subject.strip()
    if not subject:
        return None
    match = SUBJECT_PATTERN.match(subject)
    if match is None:
        return (FALLBACK_SECTION, subject)
    section = CATEGORY_BY_TYPE.get(match.group("type"))
    if section is None:
        return None
    return (section, match.group("summary").strip())


def collect_sections(subjects: list[str]) -> dict[str, list[str]]:
    """按分节聚合提交摘要，保持首次出现顺序并在分节内去重。

    发布重建或提交合并可能带出同一摘要，重复条目会让说明看起来像重复发布；只去重
    而不全局排序，读者仍能按 Git 默认顺序理解变更。
    """
    sections: dict[str, list[str]] = {section: [] for section in SECTION_ORDER}
    for subject in subjects:
        classified = classify(subject)
        if classified is None:
            continue
        section, summary = classified
        entries = sections.setdefault(section, [])
        if summary not in entries:
            entries.append(summary)
    return sections


def render(
    version: str,
    sections: dict[str, list[str]],
    source_commit: str,
    *,
    prerelease: bool | None = None,
    intro: str | None = None,
    notices: tuple[str, ...] | list[str] | None = None,
) -> str:
    """渲染统一发布说明；默认直接进入变更分节，历史重建可补充特殊简介与注意事项。

    版本号、正式版或预发布状态已经由标题和注意事项说明，不再重复输出“这是正式版”一类
    套话；固定顺序让读者先看这版改了什么，再看下载方式与限制。历史版本存在专属迁移或
    验证边界，因此保留可选的 intro/notices 覆盖，但分节顺序、空分节省略与提交行始终一致。
    """
    is_prerelease = ("-" in version) if prerelease is None else prerelease
    lines = [f"**Gmark {version}**"]
    if intro:
        lines.extend(["", intro])

    populated = [section for section in SECTION_ORDER if sections.get(section)]
    if populated:
        for section in populated:
            lines.extend(["", f"### {section}", ""])
            lines.extend(f"- {entry}" for entry in sections[section])
    elif intro is None:
        lines.extend(["", "本次发布没有可归类的变更提交。"])

    lines.extend(["", "### 下载", ""])
    lines.extend(f"- {item}" for item in DOWNLOAD_ITEMS)
    lines.extend(["", "### 注意", ""])
    notice_items = (
        notices
        if notices is not None
        else (PRERELEASE_NOTICE_ITEMS if is_prerelease else STABLE_NOTICE_ITEMS)
    )
    lines.extend(f"- {item}" for item in notice_items)
    lines.extend(["", f"提交：`{source_commit}`"])
    return "\n".join(lines) + "\n"


def _git(arguments: list[str], repository: Path) -> subprocess.CompletedProcess[str]:
    """在指定仓库执行 git，并固定 UTF-8 解码。

    发布说明会公开中文提交标题，Windows 默认代码页会把 UTF-8 输出解成乱码；这里统一
    使用 UTF-8 与 replace，避免生成阶段被非致命编码问题阻断。
    """
    return subprocess.run(
        ["git", *arguments],
        cwd=repository,
        capture_output=True,
        text=True,
        encoding="utf-8",
        errors="replace",
        check=False,
    )


def ensure_full_history(repository: Path) -> None:
    """拒绝在浅克隆中生成发布说明，避免缺失上一 tag 时静默退化成首版区间。

    工作流已使用 fetch-depth: 0；若本地或 CI 误用浅克隆，直接失败比生成缺项的公开
    说明更安全，也提示调用方补齐完整历史与 tags。
    """
    result = _git(["rev-parse", "--is-shallow-repository"], repository)
    if result.returncode != 0:
        raise SystemExit(f"git rev-parse 失败：{result.stderr.strip()}")
    if result.stdout.strip() == "true":
        raise SystemExit(
            "发布说明需要完整 Git 历史与 tags，请使用 fetch-depth: 0 后重试"
        )


def resolve_previous_tag(tag: str, repository: Path) -> str | None:
    """取当前 tag 之前最近的 v* 发布 tag；首版或无前序发布 tag 时返回 None。

    使用 git describe 而不是维护 last_release 文件，标签创建、RC 和正式版切换都以
    真实提交图为唯一依据，避免人工状态与仓库历史漂移。
    """
    result = _git(
        ["describe", "--tags", "--abbrev=0", "--match", "v*", f"{tag}^"],
        repository,
    )
    if result.returncode != 0:
        return None
    return result.stdout.strip() or None


def collect_subjects(tag: str, previous_tag: str | None, repository: Path) -> list[str]:
    """读取发布区间内非合并提交的标题；没有上一个 tag 时读取全部历史。

    忽略合并提交，避免合并节点重复描述同一批变更；只取标题，维持发布说明的可控范围。
    """
    revision = f"{previous_tag}..{tag}" if previous_tag else tag
    result = _git(
        ["log", "--no-merges", "--pretty=format:%s", revision],
        repository,
    )
    if result.returncode != 0:
        raise SystemExit(f"git log 失败：{revision}\n{result.stderr.strip()}")
    return [line for line in result.stdout.splitlines() if line.strip()]


def resolve_commit(tag: str, repository: Path) -> str:
    """取 tag 指向的完整提交号，便于发布页与源码快照逐位对照。"""
    result = _git(["rev-parse", f"{tag}^{{commit}}"], repository)
    if result.returncode != 0:
        raise SystemExit(f"git rev-parse 失败：{tag}\n{result.stderr.strip()}")
    return result.stdout.strip()


def build_notes(
    tag: str,
    version: str,
    repository: Path,
    *,
    prerelease: bool | None = None,
) -> str:
    """根据真实提交历史生成发布说明正文，供工作流与本地预览共用。"""
    ensure_full_history(repository)
    previous_tag = resolve_previous_tag(tag, repository)
    subjects = collect_subjects(tag, previous_tag, repository)
    sections = collect_sections(subjects)
    return render(
        version,
        sections,
        resolve_commit(tag, repository),
        prerelease=prerelease,
    )


def main(argv: list[str] | None = None) -> int:
    """命令行入口：支持输出到标准输出或 UTF-8/LF 文件，便于 CI 与人工预览。"""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--tag", required=True, help="发布 tag，例如 v0.2.22")
    parser.add_argument("--version", help="发布版本号，缺省去掉 tag 的 v 前缀")
    parser.add_argument("--repository", default=".", help="仓库根目录，缺省当前目录")
    parser.add_argument("--out", help="输出文件路径，缺省写到标准输出")
    parser.add_argument(
        "--prerelease",
        action="store_true",
        help="强制使用预发布简介与注意事项",
    )
    arguments = parser.parse_args(argv)

    repository = Path(arguments.repository).resolve()
    version = arguments.version or arguments.tag.removeprefix("v")
    notes = build_notes(
        arguments.tag,
        version,
        repository,
        prerelease=True if arguments.prerelease else None,
    )
    if arguments.out:
        output = Path(arguments.out)
        output.write_text(notes, encoding="utf-8", newline="\n")
    else:
        sys.stdout.write(notes)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
