"""Regression tests: panics on non-ASCII text, line endings, GIL release, determinism."""

from __future__ import annotations

import random
import sys
import threading
import time

import pytest
from sublime_search import (
    RetryableError,
    StreamingFuzzyMatcher,
    apply_diff_hunks,
    get_best_matches,
    replace_content,
    trim_diff,
    try_apply_diff_hunks,
    try_replace_content,
)


class TestMultiByteMatches:
    def test_repeated_match_starting_with_umlaut_is_multiple_matches(self) -> None:
        with pytest.raises(RetryableError, match="(?i)multiple"):
            replace_content("äx\näx\n", "äx", "y")

    def test_try_replace_content_does_not_raise(self) -> None:
        result = try_replace_content("äx\näx\n", "äx", "y")
        assert not result
        assert result.error_type == "multiple_matches"
        assert result.locations == [1, 2]

    def test_line_hint_picks_the_closest_multibyte_match(self) -> None:
        result = replace_content("→a\n→a\n→a\n", "→a", "b", line_hint=2)
        assert result.content == "→a\nb\n→a\n"
        assert result.start_line == 2

    def test_emoji_and_cjk(self) -> None:
        result = replace_content("😀 x\n漢字\n😀 x\n", "😀 x", "y", line_hint=3)
        assert result.content == "😀 x\n漢字\ny\n"


class TestUnicodeIndentation:
    def test_trim_diff_with_ideographic_space_indent(self) -> None:
        assert trim_diff("+  a\n+\u3000b") == "+  a\n+\u3000b"

    def test_trim_diff_with_nbsp_and_tabs(self) -> None:
        assert trim_diff("+\t\ta\n+\t\u00a0b") == "+\ta\n+\u00a0b"

    @pytest.mark.parametrize("blank", ["\u00a0", "\u3000\u3000", "", "  "])
    def test_trim_diff_with_blank_line(self, blank: str) -> None:
        """The cut could be inside of a character."""
        assert trim_diff(f"+    a\n+{blank}") == f"+a\n+{blank.strip(' ')}"

    def test_trim_diff_still_trims_ascii_indent(self) -> None:
        assert trim_diff("+    a\n-    b\n      c") == "+a\n-b\n  c"

    def test_indentation_flexible_with_unicode_whitespace(self) -> None:
        content = "x\n  \u3000a\n  b\ny"
        result = try_replace_content(content, "\u3000a\nb\nzz", "q")
        assert not result  # no panic, just not found


class TestClosestMatchDiff:
    """The diff to the closest match was cut inside of a character."""

    TEXT = "x" + "ä" * 1500

    def test_not_found_is_retryable(self) -> None:
        result = try_replace_content(f"{self.TEXT}b\n", f"{self.TEXT}c", "new")
        assert (result.error_type, result.retryable) == ("not_found", True)
        assert result.closest_match is not None
        assert result.closest_match.diff.endswith("ä\n...(diff truncated)")

    def test_other_hunks_are_applied(self) -> None:
        diff = f"-first\n+FIRST\n\n-{self.TEXT}c\n+new"
        result = apply_diff_hunks(f"first\n{self.TEXT}b\n", diff)
        assert (result.applied_count, result.total_count) == (1, 2)


class TestLineEndings:
    def test_crlf_file_keeps_crlf(self) -> None:
        result = replace_content("a\r\nb\r\nc\r\n", "b", "B")
        assert result.content == "a\r\nB\r\nc\r\n"

    def test_crlf_file_multiline_replacement(self) -> None:
        result = replace_content("a\r\nb\r\nc\r\n", "a\nb", "x\ny")
        assert result.content == "x\r\ny\r\nc\r\n"

    def test_lf_file_stays_lf(self) -> None:
        result = replace_content("a\nb\nc\n", "b", "B\r\nC")
        assert result.content == "a\nB\nC\nc\n"

    @pytest.mark.parametrize(
        ("content", "old", "new", "expected"),
        [
            ("a\r\nb\r\nc\n", "b", "B", "a\r\nB\r\nc\n"),
            # The lines around it keep theirs, the new ones get that of the replaced one
            ("a\nb\r\nc\nd", "a\nb\nc", "a\nB\nB2\nc", "a\nB\r\nB2\r\nc\nd"),
            ("a\r\nb\nc\r\nd", "a\nb\nc", "a\nc", "a\r\nc\r\nd"),
            # A line without an ending of its own: like the next one, or the last of the file
            ("a\nb\r\nc\n", "b", "b\nB", "a\nb\r\nB\r\nc\n"),
            ("a\nb\r\nc", "c", "c\nC", "a\nb\r\nc\r\nC"),
        ],
    )
    def test_mixed_line_endings_stay(
        self, content: str, old: str, new: str, expected: str
    ) -> None:
        result = replace_content(content, old, new)
        assert result.content == expected
        assert result.matched_text in content

    def test_diff_on_file_with_mixed_line_endings(self) -> None:
        diff = "@@\n a\n-b\n+B\n c\n@@\n-e\n"
        result = apply_diff_hunks("a\nb\r\nc\nd\r\ne\nf\r\n", diff)
        assert result.content == "a\nB\r\nc\nd\r\nf\r\n"

    def test_diff_on_crlf_file(self) -> None:
        diff = "```diff\n-b\n+B\n```"
        assert apply_diff_hunks("a\r\nb\r\nc\r\n", diff).content == "a\r\nB\r\nc\r\n"


class TestArgumentsOfToolCalls:
    """What a model puts into a tool call, and file names, can have any number and any code point."""

    @pytest.mark.parametrize(
        ("line_hint", "expected"),
        [
            (-(2**70), "b\nx\na\n"),
            (-1, "b\nx\na\n"),
            (0, "b\nx\na\n"),
            (2**32, "a\nx\nb\n"),
            (2**70, "a\nx\nb\n"),
        ],
    )
    def test_line_hint_outside_of_the_file(self, line_hint: int, expected: str) -> None:
        content = "a\nx\na\n"
        result = replace_content(content, "a", "b", line_hint=line_hint)
        assert result.content == expected
        try_result = try_replace_content(content, "a", "b", line_hint=line_hint).result
        assert try_result is not None
        assert try_result.content == expected
        diff_result = try_apply_diff_hunks(content, "-a\n+b", line_hint=line_hint)
        assert diff_result is not None
        assert diff_result.content == expected
        assert StreamingFuzzyMatcher(content).push("a\n", line_hint) is not None

    def test_line_hint_has_to_be_a_number(self) -> None:
        with pytest.raises(TypeError):
            try_replace_content("a", "a", "b", line_hint="1")  # type: ignore[arg-type]

    @pytest.mark.parametrize("bad", ["content", "old_string", "new_string"])
    def test_replace_text_with_single_surrogates(self, bad: str) -> None:
        names = ["content", "old_string", "new_string"]
        content, old, new = (
            text + "\ud83d" * (name == bad) for name, text in zip(names, "aab")
        )
        result = try_replace_content(content, old, new)
        assert not result
        assert result.error_type == "invalid_text"
        assert result.error is not None
        assert bad in result.error
        assert result.retryable is (bad != "content")

    @pytest.mark.parametrize(
        ("content", "diff"),
        [("a\ud83d", "-a\n+b\n\n-c\n+d"), ("a", "-a\n+\ud83d\n\n-c\n+d")],
    )
    def test_diff_with_single_surrogates(self, content: str, diff: str) -> None:
        result = try_apply_diff_hunks(content, diff)
        assert result is not None
        assert not result.all_applied
        assert (result.applied_count, result.total_count) == (0, 2)
        assert result.content == content
        for hunk_result in result.hunk_results:
            assert "not valid Unicode" in (hunk_result.error or "")
        assert try_apply_diff_hunks("a", "no diff \ud83d") is None

    def test_best_matches_with_undecodable_file_name(self) -> None:
        names = ["b.txt", "a\udcff.txt", "abc"]
        matches = get_best_matches("a", names)
        assert {name for name, _ in matches} == {"a\udcff.txt", "abc"}


def _not_found_case() -> tuple[str, str]:
    content = "\n".join(f"    value_{i} = compute({i}, alpha, beta)" for i in range(3000))
    search = "\n".join(f"    other_{i} = something_else({i})" for i in range(150))
    return content, search


class TestPerformance:
    def test_not_found_releases_the_gil(self) -> None:
        if not getattr(sys, "_is_gil_enabled", lambda: True)():
            pytest.skip("free-threaded build: no GIL to release")
        content, search = _not_found_case()
        ticks = 0
        done = threading.Event()

        def ticker() -> None:
            nonlocal ticks
            while not done.is_set():
                ticks += 1
                time.sleep(0.005)

        thread = threading.Thread(target=ticker)
        thread.start()
        start = time.perf_counter()
        try:
            assert not try_replace_content(content, search, "x")
        finally:
            elapsed = time.perf_counter() - start
            done.set()
            thread.join()
        expected = elapsed / 0.005
        assert ticks > expected * 0.5, (ticks, elapsed)

    def test_not_found_is_fast(self) -> None:
        content, search = _not_found_case()
        start = time.perf_counter()
        assert not try_replace_content(content, search, "x")
        assert time.perf_counter() - start < 2.0  # noqa: PLR2004

    def test_typos_in_long_lines(self) -> None:
        """The distance of long lines is only computed as far as it takes no seconds."""
        line = "".join(random.Random(1).choices("abcdefgh ", k=100_000))
        typos = f"{line[:30_000]}!{line[30_000:60_000]}!{line[60_000:]}"
        closest = try_replace_content(line, typos, "x").closest_match
        assert closest is not None
        assert closest.similarity > 0.99  # noqa: PLR2004
        assert replace_content(f"a\n{line}\nb\n", f"a\n{typos}\nb", "x").content == "x\n"
        assert not try_replace_content(f"a\n{line}\nb\n", f"a\n{line[::-1]}\nb", "x")

    def test_closest_match_is_deterministic(self) -> None:
        block = "def f():\n    return 1\n"
        content = (block + "\n") * 30
        search = "def f():\n    return 2\n    pass"
        results = {
            (r.closest_match.start_line if r.closest_match else None)
            for r in (try_replace_content(content, search, "x") for _ in range(20))
        }
        assert len(results) == 1
