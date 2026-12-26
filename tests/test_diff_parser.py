"""Tests for the diff parsing and application functionality."""

from __future__ import annotations

from typing import Any

import pytest
from sublime_search import (
    RetryableError,
    apply_diff_hunks,
    apply_diff_hunks_with_hint,
    parse_locationless_diff,
    try_apply_diff_hunks,
)


class TestParseLocationlessDiff:
    """Tests for parse_locationless_diff function."""

    def test_parse_simple_hunk(self) -> None:
        diff = " context\n-old line\n+new line\n context2"
        hunks = parse_locationless_diff(diff)

        assert len(hunks) == 1
        assert hunks[0].old_text == "context\nold line\ncontext2"
        assert hunks[0].new_text == "context\nnew line\ncontext2"

    def test_parse_multiple_hunks(self) -> None:
        diff = " ctx1\n-old1\n+new1\n\n ctx2\n-old2\n+new2"
        hunks = parse_locationless_diff(diff)

        assert len(hunks) == 2
        assert hunks[0].old_text == "ctx1\nold1"
        assert hunks[0].new_text == "ctx1\nnew1"
        assert hunks[1].old_text == "ctx2\nold2"
        assert hunks[1].new_text == "ctx2\nnew2"

    def test_parse_with_diff_tags(self) -> None:
        diff = "Some preamble\n<diff>\n context\n-old\n+new\n</diff>\nSome postamble"
        hunks = parse_locationless_diff(diff)

        assert len(hunks) == 1
        assert hunks[0].old_text == "context\nold"
        assert hunks[0].new_text == "context\nnew"

    def test_parse_with_code_block(self) -> None:
        diff = "```diff\n context\n-old\n+new\n```"
        hunks = parse_locationless_diff(diff)

        assert len(hunks) == 1
        assert hunks[0].old_text == "context\nold"
        assert hunks[0].new_text == "context\nnew"

    def test_parse_skips_diff_headers(self) -> None:
        diff = "--- a/file.txt\n+++ b/file.txt\n@@ -1,3 +1,3 @@\n context\n-old\n+new"
        hunks = parse_locationless_diff(diff)

        assert len(hunks) == 1
        assert hunks[0].old_text == "context\nold"
        assert hunks[0].new_text == "context\nnew"

    @pytest.mark.parametrize(
        ("diff", "old", "new"),
        [
            # SQL / Lua comments: `-` + `-- text`
            (" a\n--- old\n+-- new\n b", "a\n-- old\nb", "a\n-- new\nb"),
            ("--- old\n+-- new", "-- old", "-- new"),
            (" a\n--- old\n@@ ... @@", "a\n-- old", "a"),
            (" a\n--- a/b ratio\n b", "a\n-- a/b ratio\nb", "a\nb"),
            # the first line of a hunk
            (
                "--- a/f\n+++ b/f\n@@ -1 +1 @@\n--- a/b ratio\n+-- c\n b",
                "-- a/b ratio\nb",
                "-- c\nb",
            ),
            ("--- a/f\n+++ b/f\n@@ -1 +0,0 @@\n--- old\n@@ -9 +8 @@", "-- old", ""),
            # both, and an empty comment
            (" a\n--- i;\n+++ i;\n b", "a\n-- i;\nb", "a\n++ i;\nb"),
            (" a\n---\n--- Name\n---\n b", "a\n--\n-- Name\n--\nb", "a\nb"),
            # C: `+` + `++ i;`
            (" a\n-i++;\n+++ i;\n b", "a\ni++;\nb", "a\n++ i;\nb"),
            ("-i--;\n+--i;\n b", "i--;\nb", "--i;\nb"),
            ("---i;\n+i--;\n b", "--i;\nb", "i--;\nb"),
            # Markdown / YAML / TOML rulers: `-` + `---`, `+` + `+++`
            (" a\n----\n+***\n b", "a\n---\nb", "a\n***\nb"),
            (" a\n++++\n b", "a\nb", "a\n+++\nb"),
        ],
    )
    def test_parse_changed_lines_that_look_like_headers(
        self, diff: str, old: str, new: str
    ) -> None:
        """Every line starting with `---` or `+++` was dropped as a file header."""
        (hunk,) = parse_locationless_diff(diff)
        assert (hunk.old_text, hunk.new_text) == (old, new)

    @pytest.mark.parametrize(
        "header",
        [
            "--- a/f.sql\n+++ b/f.sql\n",
            "--- f.sql\t2026-01-01\n+++ f.sql\t2026-01-02\n@@ -1 +1 @@\n",
            "--- /dev/null\n+++ b/f.sql\n@@ -0,0 +1 @@\n",
            "--- f.sql\n@@ ... @@\n",
            "+++ f.sql\n@@ ... @@\n",
            "--- a/f.sql\n",
            "+++ b/f.sql\n",
            "---\n",
            "---\n--- a/f.sql\n",
            "--- a/empty\n+++ b/empty\n--- a/f.sql\n@@ -1 +1 @@\n",
            "+++\n",
        ],
    )
    def test_parse_still_skips_file_headers(self, header: str) -> None:
        (hunk,) = parse_locationless_diff(f"{header} a\n--- old\n+-- new")
        assert (hunk.old_text, hunk.new_text) == ("a\n-- old", "a\n-- new")

    @pytest.mark.parametrize(
        "between",
        [
            "@@ -8,2 +8,2 @@\n",
            "--- a/g.py\n+++ b/g.py\n",
            "--- g.py\n+++ g.py\n",
            "--- g\t2026-01-01\n+++ h\t2026-01-02\n@@ -8,2 +8,2 @@\n",
            "diff --git a/g.py b/g.py\nindex 1..2\n--- a/g.py\n+++ b/g.py\n@@ -8 +8 @@\n",
        ],
    )
    def test_parse_headers_end_a_hunk(self, between: str) -> None:
        """The hunks of an ordinary unified diff were merged into one."""
        diff = f"@@ -1,2 +1,2 @@\n a\n-b\n+c\n{between} x\n-y\n+z\n---\n"
        hunks = parse_locationless_diff(diff)
        assert [(h.old_text, h.new_text) for h in hunks] == [
            ("a\nb", "a\nc"),
            ("x\ny", "x\nz"),
        ]

    def test_parse_pure_addition(self) -> None:
        diff = " context\n+new line\n context2"
        hunks = parse_locationless_diff(diff)

        assert len(hunks) == 1
        assert hunks[0].old_text == "context\ncontext2"
        assert hunks[0].new_text == "context\nnew line\ncontext2"

    def test_parse_pure_deletion(self) -> None:
        diff = " context\n-deleted line\n context2"
        hunks = parse_locationless_diff(diff)

        assert len(hunks) == 1
        assert hunks[0].old_text == "context\ndeleted line\ncontext2"
        assert hunks[0].new_text == "context\ncontext2"

    def test_parse_empty_returns_empty(self) -> None:
        hunks = parse_locationless_diff("")
        assert len(hunks) == 0

    def test_parse_no_diff_lines_returns_empty(self) -> None:
        diff = "Just some regular text\nwithout any diff markers"
        hunks = parse_locationless_diff(diff)
        assert len(hunks) == 0

    def test_hunk_has_raw_text(self) -> None:
        diff = " context\n-old\n+new"
        hunks = parse_locationless_diff(diff)

        assert len(hunks) == 1
        assert " context\n-old\n+new" in hunks[0].raw

    def test_hunk_repr(self) -> None:
        diff = " context\n-old\n+new"
        hunks = parse_locationless_diff(diff)

        repr_str = repr(hunks[0])
        assert "DiffHunk" in repr_str
        assert "old=" in repr_str
        assert "new=" in repr_str


class TestBlocks:
    """The diff in <diff> tags or ```diff fences."""

    def test_code_fence_in_the_diff(self) -> None:
        """The diff ended at the first three backticks."""
        added = "\n```python\nrun()\n```\n\nMore text"
        diff = "\n".join([" Intro", *(f"+{line}" for line in added.split("\n"))])
        for text in (diff, f"```diff\n{diff}\n```", f"<diff>\n{diff}\n</diff>"):
            result = apply_diff_hunks("# Doc\n\nIntro\n\nEnd\n", text)
            assert result.content == f"# Doc\n\nIntro\n{added}\n\nEnd\n"

    def test_diff_of_a_file_with_diffs(self) -> None:
        content = "```diff\n-x\n+y\n```\n<diff>\n</diff>\nend"
        diff = " ```diff\n--x\n+-z\n +y\n ```\n <diff>\n </diff>\n-end\n+END"
        expected = "```diff\n-z\n+y\n```\n<diff>\n</diff>\nEND"
        for text in (diff, f"```diff\n{diff}\n```", f"<diff>\n{diff}\n</diff>"):
            assert apply_diff_hunks(content, text).content == expected

    @pytest.mark.parametrize(
        "text",
        [
            "First:\n```diff\n-a\n+A\n```\nThen:\n```diff\n-c\n+C\n```\nDone.",
            "<diff>\n-a\n+A\n</diff>\n<diff>\n-c\n+C\n</diff>",
            "<diff>\n-a\n+A\n</diff><diff>\n-c\n+C\n</diff>",
            "  <diff>\n-a\n+A\n</diff>\n\n  <diff>\n-c\n+C\n  </diff>\n",
            "<diff>\n```diff\n-a\n+A\n```\n</diff>\n<diff>\n```diff\n-c\n+C\n```\n</diff>",
            "```diff file.py\r\n-a\r\n+A\r\n```\r\n```diff\r\n-c\r\n+C\r\n```\r\n",
        ],
    )
    def test_several_blocks(self, text: str) -> None:
        """Only the first one was applied, and all_applied was True."""
        result = apply_diff_hunks("a\nb\nc\n", text)
        assert (result.applied_count, result.total_count) == (2, 2)
        assert result.content == "A\nb\nC\n"

    @pytest.mark.parametrize(
        "text",
        [
            "```diff\n-a\n+b```",
            "<diff>-a\n+b</diff>\n",
            "<diff>\n-a\n+b\n  </diff>",
            "\n  ```diff\n-a\n+b\n  ```\n",
            "```diff\n-a\n+b",
            "```diff\n-a\n+b```\nDone.",
            "<diff>\n-a\n+b</diff>\n\nThis renames it.",
            "<diff>\r\n-a\r\n+b</diff>\r\n\r\n- a list\r\n",
            "```diff\n-a\n+b```\nRun:\n```\nmake\n```\n",
            "<diff>\n```diff\n-a\n+b```\n</diff>\nDone.",
            "  <diff>\n-a\n+b\n  </diff>\nDone.",
            "```diff\n-a\n+b\n  ```\n\nDone.",
        ],
    )
    def test_sloppy_markers(self, text: str) -> None:
        (hunk,) = [h for h in parse_locationless_diff(text) if h.raw != "- a list"]
        assert (hunk.old_text, hunk.new_text) == ("a", "b")

    @pytest.mark.parametrize("marker", ["```", "</diff>"])
    def test_sloppy_markers_of_several_blocks(self, marker: str) -> None:
        """The closing marker was written into the file."""
        opening = "```diff" if marker == "```" else "<diff>"
        text = f"{opening}\n-a\n+A{marker}\n\n{opening}\n-c\n+C{marker}\nDone."
        assert apply_diff_hunks("a\nb\nc\n", text).content == "A\nb\nC\n"

    @pytest.mark.parametrize("marker", ["```", "</diff>"])
    @pytest.mark.parametrize("end", ["", "\nDone."])
    def test_marker_in_the_file(self, marker: str, end: str) -> None:
        """Such a line ends the diff only if nothing of it follows."""
        opening = "```diff" if marker == "```" else "<diff>"
        for content, diff, expected in [
            (f"a{marker}\n", f"-a{marker}\n+b{marker}\n{marker}", f"b{marker}\n"),
            (f"a{marker}\n", f"-a{marker}\n+b{marker}{marker}", f"b{marker}\n"),
            (f"a\n{marker}\nb\n", f"-a\n+A\n {marker}\n-b\n+B", f"A\n{marker}\nB\n"),
            (f"a\n{marker}\nb\n", f"-a\n+A\n {marker}\n\n-b\n+B", f"A\n{marker}\nB\n"),
            ("a\n", f" a\n+{marker}x\n+{marker}", f"a\n{marker}x\n{marker}\n"),
            ("a\n\nb\n", f"-a\n+A{marker}\n \n-b\n+B", f"A{marker}\n\nB\n"),
            ("a\n", f"-a\n+x {marker} y\n{marker}", f"x {marker} y\n"),
        ]:
            result = apply_diff_hunks(content, f"{opening}\n{diff}{end}")
            assert (result.content, result.all_applied) == (expected, True)


class TestWholeLines:
    """A hunk consists of whole lines."""

    @pytest.mark.parametrize(
        ("content", "diff"),
        [
            ("import os.path\n", "-import os\n+import sys"),
            (
                "def f():\n    return total_price\n",
                " def f():\n-    return total\n+    return 0",
            ),
            ("a = max = 1\nb\n", "-max = 1\n b"),
            # a blank line that isn't there
            ("a\nb\nc\n", " a\n-b\n "),
            ("a\nb\nc", " c\n+d\n "),
        ],
    )
    def test_other_text_in_the_line(self, content: str, diff: str) -> None:
        """The hunk was applied to an unrelated line."""
        with pytest.raises(RetryableError):
            apply_diff_hunks(content, diff)

    def test_longer_line_is_no_second_match(self) -> None:
        diff = "-t = 3\n+t = 5"
        assert apply_diff_hunks("t = 3\nt = 30\n", diff).content == "t = 5\nt = 30\n"
        result = apply_diff_hunks(
            "t = 3\nmax_t = 3\nt = 30\nt = 3\n", diff, replace_all=True
        )
        assert result.content == "t = 5\nmax_t = 3\nt = 30\nt = 5\n"

    def test_blank_lines_at_the_end_have_to_match(self) -> None:
        diff = " a\n-b\n+B\n "
        assert (
            apply_diff_hunks("a\nb\nc\n\na\nb\n\nc\n", diff).hunk_results[0].start_line
            == 5
        )
        # an editor shows an empty line after the last line break
        assert apply_diff_hunks("a\nb\n", diff).content == "a\nB\n"

    def test_indentation_is_kept(self) -> None:
        content = "if a:\n    x = 1  \n    y = 2\n"
        result = apply_diff_hunks(content, "-x = 1\n+x = 2")
        assert result.content == "if a:\n    x = 2  \n    y = 2\n"

    def test_ambiguous_context_with_other_indentation(self) -> None:
        """The first match was edited."""
        content = "def a():\n    log()\n    run()\n\nif b:\n    def a():\n        log()\n        run()\n"
        diff = " log()\n-run()\n+stop()"
        with pytest.raises(RetryableError):
            apply_diff_hunks(content, diff)
        assert (
            apply_diff_hunks_with_hint(content, diff, 8).hunk_results[0].start_line == 7
        )


class TestRemovedLines:
    """Removed lines go with their line break."""

    @pytest.mark.parametrize(
        ("content", "diff", "expected"),
        [
            ("a\nb\nc\n", "-b", "a\nc\n"),
            ("a\nb\nc\n", "@@ -2 +1,0 @@\n-b", "a\nc\n"),
            ("a\nb\nc\nd\n", "-b\n-c", "a\nd\n"),
            ("a\nb\n\nc\n", "-b\n-", "a\nc\n"),
            ("a\r\nb\r\nc\r\n", "-b", "a\r\nc\r\n"),
            ("if a:\n    b\n    c\n", "-b", "if a:\n    c\n"),
            ("if a:\n    b\n    c\n    d\n", "-  b\n-  c", "if a:\n    d\n"),
            # the lines before the last one keep their line breaks
            ("a\nb", "-b", "a\n"),
            ("a\nb", " a\n-b", "a\n"),
            ("a\n\nb", " a\n \n-b", "a\n\n"),
            ("a", "-a", ""),
            # replaced by an empty line
            ("a\nb\nc\n", "-b\n+", "a\n\nc\n"),
        ],
    )
    def test_removed_lines(self, content: str, diff: str, expected: str) -> None:
        result = apply_diff_hunks(content, diff)
        assert result.content == expected

    def test_replace_all(self) -> None:
        assert (
            apply_diff_hunks("a\nx\n  x\nb\nx", "-x", replace_all=True).content
            == "a\nb\n"
        )

    def test_line_numbers(self) -> None:
        for diff in ("-b\n-c", " b\n-c", " b\n-c\n+d", "-b\n c"):
            (hunk,) = apply_diff_hunks("a\nb\nc\nd\n", diff).hunk_results
            assert (hunk.start_line, hunk.end_line) == (2, 3)


class TestNoNewlineMarker:
    """`\\ No newline at end of file` follows the line it is about."""

    def test_last_line_is_replaced(self) -> None:
        """The marker ended the hunk: the line was removed, but the new one was not added."""
        marker = "\\ No newline at end of file\n"
        diff = f"@@ -1,2 +1,2 @@\n a = 1\n-b = 2\n{marker}+b = 3\n{marker}"
        result = apply_diff_hunks("a = 1\nb = 2", diff)
        assert (result.applied_count, result.total_count) == (1, 1)
        assert result.content == "a = 1\nb = 3"

    def test_removed_line_that_looks_like_a_header(self) -> None:
        diff = " a\n---\n\\ No newline at end of file\n+b\n"
        assert apply_diff_hunks("a\n--", diff).content == "a\nb"

    @pytest.mark.parametrize(
        "diff",
        [
            " a\n-b\n\\ No newline at end of file\n+b\n",
            " a\n-b\n+b\n\\ No newline at end of file\n",
        ],
    )
    def test_only_the_line_break_changes(self, diff: str) -> None:
        """The line was deleted. Changing only the final line break is not supported."""
        with pytest.raises(RetryableError):
            apply_diff_hunks("a\nb", diff)


class TestApplyDiffHunks:
    """Tests for apply_diff_hunks function."""

    def test_apply_simple_diff(self) -> None:
        content = "line1\nold line\nline3"
        diff = " line1\n-old line\n+new line\n line3"

        result = apply_diff_hunks(content, diff)

        assert result.content == "line1\nnew line\nline3"
        assert result.applied_count == 1
        assert result.total_count == 1
        assert result.all_applied

    def test_apply_multiple_hunks(self) -> None:
        content = "aaa\nbbb\nccc\nddd\neee"
        diff = " aaa\n-bbb\n+BBB\n ccc\n\n ccc\n-ddd\n+DDD\n eee"

        result = apply_diff_hunks(content, diff)

        assert result.content == "aaa\nBBB\nccc\nDDD\neee"
        assert result.applied_count == 2
        assert result.all_applied

    def test_apply_no_hunks_raises(self) -> None:
        content = "some content"
        diff = "no diff markers here"

        with pytest.raises(ValueError, match="No diff hunks found"):
            apply_diff_hunks(content, diff)

    def test_apply_no_match_raises(self) -> None:
        content = "completely different content"
        diff = " context\n-old\n+new"

        # No match is a retryable error - agent should re-read file
        with pytest.raises(RetryableError, match="could be applied"):
            apply_diff_hunks(content, diff)

    def test_apply_partial_success(self) -> None:
        content = "line1\nmatch\nline3"
        diff = " line1\n-match\n+MATCH\n\n nomatch\n-x\n+y"

        result = apply_diff_hunks(content, diff)

        # First hunk succeeds, second fails
        assert result.applied_count == 1
        assert result.total_count == 2
        assert not result.all_applied
        assert result.content == "line1\nMATCH\nline3"

    def test_hunk_results_detail(self) -> None:
        content = "ctx\nold\nctx2"
        diff = " ctx\n-old\n+new\n ctx2"

        result = apply_diff_hunks(content, diff)

        assert len(result.hunk_results) == 1
        assert result.hunk_results[0].success
        assert result.hunk_results[0].strategy is not None
        assert result.hunk_results[0].start_line is not None

    def test_preserves_indentation(self) -> None:
        content = "def foo():\n    old_code()\n    more()"
        diff = " def foo():\n-    old_code()\n+    new_code()\n     more()"

        result = apply_diff_hunks(content, diff)

        assert "    new_code()" in result.content

    def test_result_bool_true_when_all_applied(self) -> None:
        content = "ctx\nold\nctx2"
        diff = " ctx\n-old\n+new\n ctx2"

        result = apply_diff_hunks(content, diff)
        assert bool(result) is True

    def test_result_bool_false_when_partial(self) -> None:
        content = "ctx\nold\nctx2"
        diff = " ctx\n-old\n+new\n ctx2\n\n nomatch\n-x\n+y"

        result = apply_diff_hunks(content, diff)
        assert bool(result) is False

    def test_result_repr(self) -> None:
        content = "ctx\nold\nctx2"
        diff = " ctx\n-old\n+new\n ctx2"

        result = apply_diff_hunks(content, diff)
        repr_str = repr(result)

        assert "ApplyDiffResult" in repr_str
        assert "1/1" in repr_str


class TestApplyDiffHunksWithHint:
    """Tests for apply_diff_hunks_with_hint function."""

    def test_apply_with_line_hint(self) -> None:
        # Content with duplicate patterns
        content = "def a():\n    x = 1\n\ndef b():\n    x = 1"
        diff = " def b():\n-    x = 1\n+    x = 2"

        # Line hint points to the second occurrence (line 5)
        result = apply_diff_hunks_with_hint(content, diff, line_hint=5)

        assert "def b():\n    x = 2" in result.content
        # First occurrence should be unchanged
        assert "def a():\n    x = 1" in result.content


class TestTryApplyDiffHunks:
    """Tests for try_apply_diff_hunks function."""

    def test_returns_none_for_no_hunks(self) -> None:
        result = try_apply_diff_hunks("content", "no diff markers")
        assert result is None

    def test_returns_result_for_no_match(self) -> None:
        result = try_apply_diff_hunks("different", " ctx\n-old\n+new")

        assert result is not None
        assert result.applied_count == 0
        assert result.total_count == 1
        assert not result.all_applied

    def test_hunk_results_if_no_hunk_was_applied(self) -> None:
        """They were empty."""
        content, diff = "a\nb\nb\n", " ctx\n-old\n+new\n\n-b\n+c\n\n+d"
        result = try_apply_diff_hunks(content, diff)

        assert result is not None
        assert (result.applied_count, result.total_count) == (0, 3)
        reasons = [(hunk.error or "").splitlines()[0] for hunk in result.hunk_results]
        assert reasons == [
            "Search text not found in file.",
            "Pattern found at multiple locations (lines: 2, 3).",
            "Pure insertion hunk (no context) - skipped",
        ]
        # the exception names them as well
        with pytest.raises(RetryableError) as exc_info:
            apply_diff_hunks(content, diff)
        assert str(exc_info.value).splitlines()[1:-1] == [
            f"Hunk {i}: {reason}" for i, reason in enumerate(reasons, 1)
        ]

    def test_replace_all_with_line_hint(self) -> None:
        """Only the closest match was replaced."""
        result = try_apply_diff_hunks("a\nb\na\n", "-a\n+A", replace_all=True, line_hint=3)

        assert result is not None
        assert result.content == "A\nb\nA\n"

    def test_returns_result_for_success(self) -> None:
        result = try_apply_diff_hunks("ctx\nold", " ctx\n-old\n+new")

        assert result is not None
        assert result.applied_count == 1
        assert result.all_applied
        assert result.content == "ctx\nnew"

    def test_with_line_hint(self) -> None:
        content = "a\nx\nb\nx"
        diff = " b\n-x\n+y"

        result = try_apply_diff_hunks(content, diff, line_hint=4)

        assert result is not None
        assert result.applied_count == 1


class TestHunkResult:
    """Tests for HunkResult class."""

    def test_hunk_result_success(self) -> None:
        content = "ctx\nold\nctx2"
        diff = " ctx\n-old\n+new\n ctx2"

        result = apply_diff_hunks(content, diff)
        hunk_result = result.hunk_results[0]

        assert hunk_result.success
        assert hunk_result.strategy is not None
        assert hunk_result.error is None
        assert bool(hunk_result) is True

    def test_hunk_result_failure(self) -> None:
        content = "ctx\nold\nctx2\n\ndifferent"
        diff = " ctx\n-old\n+new\n ctx2\n\n nomatch\n-x\n+y"

        result = apply_diff_hunks(content, diff)

        # Second hunk should fail
        assert len(result.hunk_results) == 2
        failed_result = result.hunk_results[1]
        assert not failed_result.success
        assert failed_result.error is not None
        assert bool(failed_result) is False

    def test_hunk_result_repr(self) -> None:
        content = "ctx\nold\nctx2"
        diff = " ctx\n-old\n+new\n ctx2"

        result = apply_diff_hunks(content, diff)
        repr_str = repr(result.hunk_results[0])

        assert "HunkResult" in repr_str
        assert "success=True" in repr_str


class TestHunksReferToTheOriginal:
    """The removed lines of a hunk are not looked for in the text that an earlier hunk wrote."""

    @pytest.mark.parametrize(
        "options", [{}, {"line_hint": 1}, {"replace_all": True}], ids=str
    )
    @pytest.mark.parametrize(
        ("content", "diff", "expected"),
        [
            (
                "def a():\n    return 1\n\ndef b():\n    return 2\n",
                "@@\n-    return 1\n+    return 2\n@@\n-    return 2\n+    return 3\n",
                "def a():\n    return 2\n\ndef b():\n    return 3\n",
            ),
            (
                "one\nmiddle\ntwo\n",
                "@@\n-one\n+two\n@@\n-two\n+one\n",
                "two\nmiddle\none\n",
            ),
            # The new text is what the second hunk has literally, but the file is indented with tabs
            (
                "\treturn 1\n#\n\treturn 2\n",
                "@@\n-    return 1\n+    return 2\n@@\n-    return 2\n+    return 3\n",
                "    return 2\n#\n    return 3\n",
            ),
            # After the removal, `a` and `b` are neighbours at the start, too
            (
                "a\nx\nb\n#\na\nb\n",
                "@@\n-x\n@@\n a\n-b\n+c\n",
                "a\nb\n#\na\nc\n",
            ),
        ],
    )
    def test_earlier_changes_are_no_candidates(
        self, content: str, diff: str, expected: str, options: dict[str, Any]
    ) -> None:
        result = try_apply_diff_hunks(content, diff, **options)

        assert result is not None
        assert result.all_applied
        assert result.content == expected

    def test_a_hunk_may_continue_an_earlier_one(self) -> None:
        # Not a valid diff, but models write it
        diff = "@@\n-one\n+uno\n@@\n uno\n-two\n+dos\n@@\n-dos\n+zwei\n"

        result = apply_diff_hunks("one\ntwo\n", diff)

        assert result.all_applied
        assert result.content == "uno\nzwei\n"

    def test_escaped_quotes_in_a_diff(self) -> None:
        diff = '@@\n-print(\\"a\\")\n+print(\\"b\\")\n@@\n-print("b")\n+print("c")\n'

        result = apply_diff_hunks('print("a")\nx\nprint("b")\n', diff)

        assert result.all_applied
        assert result.content == 'print("b")\nx\nprint("c")\n'
