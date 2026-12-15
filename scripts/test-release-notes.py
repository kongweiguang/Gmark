#!/usr/bin/env python3
# @author kongweiguang
"""验证发布说明生成器的分类边界、渲染顺序与真实 Git 区间行为。"""

from __future__ import annotations

import importlib.util
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path


SCRIPT = Path(__file__).resolve().with_name("release-notes.py")
SPEC = importlib.util.spec_from_file_location("gmark_release_notes", SCRIPT)
if SPEC is None or SPEC.loader is None:
    raise RuntimeError(f"无法加载发布说明生成器：{SCRIPT}")
release_notes = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = release_notes
SPEC.loader.exec_module(release_notes)


def run_git(repository: Path, *arguments: str) -> str:
    """在临时仓库执行固定测试命令，避免受 Windows 代码页或全局 Git 配置影响。"""
    result = subprocess.run(
        ["git", *arguments],
        cwd=repository,
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=True,
    )
    return result.stdout.strip()


def commit(repository: Path, subject: str) -> str:
    """创建可复现的空提交并返回完整 SHA，便于核对 tag 区间与提交行。"""
    run_git(repository, "commit", "--allow-empty", "-m", subject)
    return run_git(repository, "rev-parse", "HEAD")


class ReleaseNotesTests(unittest.TestCase):
    """覆盖约定式提交归类、去重与空分节，避免发布模板随实现漂移。"""

    def test_feat_fix_and_improvement_types_are_grouped(self) -> None:
        """功能、修复与工程改善必须落到各自分节，并去掉类型、scope 与破坏性标记。"""
        sections = release_notes.collect_sections(
            [
                "feat(editor): 支持离线导出",
                "fix(windows): 修复输入法候选顺序",
                "perf(markdown): 降低大文档首屏开销",
                "polish(markdown): 优化行内媒体显示",
                "docs: 补充安装说明",
            ]
        )

        self.assertEqual(sections["新功能"], ["支持离线导出"])
        self.assertEqual(sections["修复"], ["修复输入法候选顺序"])
        self.assertEqual(
            sections["改进"],
            ["降低大文档首屏开销", "优化行内媒体显示", "补充安装说明"],
        )

    def test_release_housekeeping_and_unknown_types_are_skipped(self) -> None:
        """版本准备与未知类型只服务发布流程，不应混入对外变更列表。"""
        self.assertIsNone(release_notes.classify("chore(release): 发布 v0.2.22"))
        self.assertIsNone(release_notes.classify("release: prepare v0.2.22"))
        self.assertIsNone(release_notes.classify("security: 内部调整"))

    def test_breaking_marker_and_missing_scope_are_handled(self) -> None:
        """破坏性标记与缺省 scope 仍要正确归类并保留正文摘要。"""
        self.assertEqual(
            release_notes.classify("feat!: 重建工作区"), ("新功能", "重建工作区")
        )

    def test_unconventional_subject_falls_back_to_improvements(self) -> None:
        """不符合约定式提交的标题按改进收录，避免真实变更被静默丢弃。"""
        self.assertEqual(
            release_notes.classify("更新 README 与界面截图"),
            ("改进", "更新 README 与界面截图"),
        )

    def test_duplicate_summaries_appear_once_per_section(self) -> None:
        """同一摘要重复出现时只保留首次条目，防止发布页内容翻倍。"""
        sections = release_notes.collect_sections(
            ["fix: 广播取消后停止写入后续目标", "fix(core): 广播取消后停止写入后续目标"]
        )

        self.assertEqual(sections["修复"], ["广播取消后停止写入后续目标"])

    def test_render_keeps_section_order_and_omits_empty_sections(self) -> None:
        """分节顺序固定为新功能、改进、修复，空分节不输出空标题。"""
        rendered = release_notes.render(
            "0.2.22",
            {"新功能": ["支持新视图"], "改进": [], "修复": ["修复焦点丢失"]},
            "abc123",
        )

        self.assertLess(rendered.index("### 新功能"), rendered.index("### 修复"))
        self.assertNotIn("### 改进", rendered)
        self.assertLess(rendered.index("### 修复"), rendered.index("### 下载"))
        self.assertLess(rendered.index("### 下载"), rendered.index("### 注意"))
        self.assertIn("提交：`abc123`", rendered)

    def test_stable_notes_describe_gmark_installers_and_updater_notices(self) -> None:
        """正式版必须保留专属更新边界，但不应重复输出“这是正式版”的套话。"""
        rendered = release_notes.render("0.2.22", {}, "abc123")

        self.assertNotIn("这是 Gmark 正式版。", rendered)
        self.assertIn("签名更新清单", rendered)
        self.assertIn("checksums-gmark-installers.txt", rendered)
        self.assertIn("Velopack", rendered)
        self.assertIn("GPL-3.0-or-later", rendered)
        self.assertNotIn("预发布", rendered)

    def test_prerelease_notes_use_prerelease_notices(self) -> None:
        """预发布版本要在注意项中说明备份要求，且不复用正式版更新承诺。"""
        rendered = release_notes.render("0.2.22-rc.1", {}, "abc123")

        self.assertNotIn("这是 Gmark 预发布版", rendered)
        self.assertIn("预发布测试版", rendered)
        self.assertIn("备份", rendered)
        self.assertNotIn("从修复版本开始", rendered)

    def test_render_allows_historical_intro_and_notice_overrides(self) -> None:
        """历史重建可补充当版迁移限制，同时保持统一标题、分节和提交行。"""
        rendered = release_notes.render(
            "0.1.0",
            {"改进": ["首个版本整理"]},
            "abc123",
            intro="这是 Gmark 首个公开版本。",
            notices=("历史版本专属限制",),
        )

        self.assertIn("这是 Gmark 首个公开版本。", rendered)
        self.assertIn("- 历史版本专属限制", rendered)
        self.assertNotIn("Velopack", rendered)
        self.assertIn("提交：`abc123`", rendered)


class ReleaseNotesGitTests(unittest.TestCase):
    """用真实临时 Git 仓库验证上一发布 tag 区间与完整提交号的读取。"""

    def make_repository(self) -> tuple[tempfile.TemporaryDirectory[str], Path]:
        """建立隔离仓库，避免测试依赖当前工作区的 tag 与历史状态。"""
        temporary = tempfile.TemporaryDirectory(prefix="gmark-release-notes-test-")
        repository = Path(temporary.name)
        run_git(repository, "init", "--quiet")
        run_git(repository, "config", "user.name", "Gmark Test")
        run_git(repository, "config", "user.email", "gmark-test@example.com")
        return temporary, repository

    def test_tag_range_excludes_previous_release_and_housekeeping(self) -> None:
        """发布说明只取上一 tag 之后的非合并提交，并排除版本准备提交。"""
        temporary, repository = self.make_repository()
        with temporary:
            commit(repository, "feat(ui): 初始界面")
            run_git(repository, "tag", "-a", "v0.1.0", "-m", "Gmark v0.1.0")
            commit(repository, "chore(release): prepare v0.2.0")
            commit(repository, "feat(editor): 支持新视图")
            source_commit = commit(repository, "fix(editor): 修复焦点丢失")
            run_git(repository, "tag", "-a", "v0.2.0", "-m", "Gmark v0.2.0")

            notes = release_notes.build_notes("v0.2.0", "0.2.0", repository)

            self.assertIn("- 支持新视图", notes)
            self.assertIn("- 修复焦点丢失", notes)
            self.assertNotIn("初始界面", notes)
            self.assertNotIn("prepare v0.2.0", notes)
            self.assertIn(f"提交：`{source_commit}`", notes)

    def test_first_release_reads_all_history(self) -> None:
        """首个发布 tag 没有前序 tag 时应收录历史提交，而不是输出空正文。"""
        temporary, repository = self.make_repository()
        with temporary:
            commit(repository, "feat(ui): 初始界面")
            run_git(repository, "tag", "-a", "v0.1.0", "-m", "Gmark v0.1.0")

            notes = release_notes.build_notes("v0.1.0", "0.1.0", repository)

            self.assertIn("- 初始界面", notes)

    def test_cli_writes_utf8_without_bom_or_crlf(self) -> None:
        """Windows 命令行写出的说明必须保持无 BOM 的 UTF-8 与 LF 换行。"""
        temporary, repository = self.make_repository()
        with temporary:
            commit(repository, "feat(editor): 支持中文提交说明")
            run_git(repository, "tag", "-a", "v0.1.0", "-m", "Gmark v0.1.0")
            output = repository / "release-notes.md"

            subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT),
                    "--tag",
                    "v0.1.0",
                    "--repository",
                    str(repository),
                    "--out",
                    str(output),
                ],
                check=True,
            )
            raw = output.read_bytes()

            self.assertFalse(raw.startswith(b"\xef\xbb\xbf"))
            self.assertNotIn(b"\r\n", raw)
            self.assertIn("- 支持中文提交说明", raw.decode("utf-8"))


if __name__ == "__main__":
    unittest.main()
