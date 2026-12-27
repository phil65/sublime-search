"""Tests for content_replacer improvements.

These tests verify the improvements outlined in IMPROVEMENTS.md:
1. Empty string validation
2. Block anchor threshold
3. CRLF line ending handling
4. Enhanced multiple matches error message
5. RetryableError exception for recoverable errors
"""

from __future__ import annotations

from typing import Any

import pytest
from sublime_search import (
    RetryableError,
    replace_content,
    try_replace_content,
)


class TestEmptyStringValidation:
    """Tests for empty string validation improvement."""

    def test_empty_old_string_gives_clear_error(self) -> None:
        """Empty old_string should give a clear 'cannot be empty' error."""
        with pytest.raises(RetryableError, match="cannot be empty"):
            replace_content("some content", "", "new text")

    def test_try_replace_empty_string(self) -> None:
        """try_replace_content with empty string should return error details."""
        result = try_replace_content("some content", "", "new text")

        assert not result.success
        assert result.error_type == "not_found"
        assert result.error is not None
        assert "cannot be empty" in result.error


class TestCRLFNormalization:
    """Tests for CRLF line ending normalization improvement."""

    def test_crlf_content_with_lf_search(self) -> None:
        """Content with CRLF should match search text with LF."""
        content = "line 1\r\nline 2\r\nline 3"
        result = replace_content(content, "line 2", "replaced")

        assert "replaced" in result.content
        assert result.start_line == 2

    def test_lf_content_with_crlf_search(self) -> None:
        """Content with LF should match search text with CRLF."""
        content = "line 1\nline 2\nline 3"
        result = replace_content(content, "line 1\r\nline 2", "replaced")

        assert "replaced" in result.content

    def test_multiline_crlf_normalization(self) -> None:
        """Multi-line CRLF content and search should work together."""
        content = "def foo():\r\n    return 1\r\n"
        result = replace_content(
            content,
            "def foo():\r\n    return 1",
            "def foo():\n    return 2",
        )

        assert "return 2" in result.content

    def test_mixed_crlf_in_multiline_block(self) -> None:
        """Content with CRLF should match multi-line search with LF."""
        content = "def test():\r\n    x = 1\r\n    return x"
        result = replace_content(
            content,
            "def test():\n    x = 1\n    return x",
            "def test():\n    return 42",
        )

        assert "return 42" in result.content

    @pytest.mark.parametrize(
        ("content", "old", "new"),
        [
            ("a\r\nb\r\nc", "a\r\nb", "a\nb"),
            ("a\nb\nc", "a\r\nb", "a\nb"),
            ("a\nb\nc", "a\nb", "a\r\nb"),
            ("a\nb\nc", "x\r\ny", "x\ny"),
        ],
    )
    def test_line_ending_only_difference_is_no_change(
        self, content: str, old: str, new: str
    ) -> None:
        """old_string and new_string differing only in CRLF vs LF return no_change."""
        result = try_replace_content(content, old, new)
        assert not result.success
        assert result.error_type == "no_change"
        assert not result.retryable

        with pytest.raises(ValueError, match="different"):
            replace_content(content, old, new)


class TestMultipleMatchesPreviews:
    """Tests for enhanced multiple matches error message with previews."""

    def test_multiple_matches_shows_previews(self) -> None:
        """Multiple matches error should include content previews."""
        content = "def foo():  # Helper\n    pass\n\ndef foo():  # Main\n    pass"

        with pytest.raises(RetryableError) as exc_info:
            replace_content(content, "def foo():", "def bar():")

        error_msg = str(exc_info.value)

        # Should include preview section
        assert "Match previews" in error_msg
        # Should include line numbers with content
        assert "Line " in error_msg

    def test_multiple_matches_includes_location_context(self) -> None:
        """Error message should help distinguish between matches."""
        content = "x = 1  # first assignment\ny = 2\nx = 1  # second assignment"

        with pytest.raises(RetryableError) as exc_info:
            replace_content(content, "x = 1", "x = 42")

        error_msg = str(exc_info.value)

        # Should show multiple locations
        assert "lines:" in error_msg
        # Should include preview helping identify which is which
        assert "Match previews" in error_msg

    def test_try_replace_multiple_matches_has_locations(self) -> None:
        """try_replace_content should return locations for multiple matches."""
        content = "test\nother\ntest"
        result = try_replace_content(content, "test", "replaced")

        assert not result.success
        assert result.error_type == "multiple_matches"
        assert result.locations is not None
        assert result.locations == [1, 3]


class TestBlockAnchorThreshold:
    """Tests for block anchor similarity threshold improvement."""

    def test_block_anchor_accepts_high_similarity(self) -> None:
        """Block anchor should accept matches with high middle similarity."""
        content = "def function():\n    yield item * 2\n    return True"
        # Only one character different in middle - should still match
        result = replace_content(
            content,
            "def function():\n    yield item * 3\n    return True",
            "def function():\n    return False",
        )

        # Should match via block_anchor strategy
        assert "return False" in result.content

    def test_block_anchor_rejects_very_low_similarity(self) -> None:
        """Block anchor should reject when middle content is completely different."""
        content = "def function():\n    completely different code here\n    return True"

        # Try to match with very different middle content
        result = try_replace_content(
            content,
            "def function():\n    something entirely else blah blah\n    return True",
            "def function():\n    new code\n    return True",
        )

        # Should fail because middle line similarity is too low
        # With threshold 0.6, very different content should not match
        if result.success:
            # If it matched, it should NOT be via block_anchor
            assert result.result is not None
            assert result.result.strategy != "block_anchor"


class TestReplaceContentBasic:
    """Basic tests for replace_content to ensure existing functionality works."""

    def test_simple_replacement(self) -> None:
        """Basic replacement should work."""
        content = "hello world"
        result = replace_content(content, "world", "universe")

        assert result.content == "hello universe"
        assert result.matched_text == "world"
        assert result.strategy == "simple"

    def test_multiline_replacement(self) -> None:
        """Multi-line replacement should work."""
        content = "def foo():\n    return 1\n\ndef bar():\n    pass"
        result = replace_content(
            content, "def foo():\n    return 1", "def foo():\n    return 42"
        )

        assert "return 42" in result.content
        assert "def bar():" in result.content

    def test_line_hint_disambiguates(self) -> None:
        """Line hint should select the closest match."""
        content = "test\nother\ntest"
        result = replace_content(content, "test", "replaced", line_hint=3)

        assert result.content == "test\nother\nreplaced"
        assert result.start_line == 3

    def test_replace_all(self) -> None:
        """replace_all=True should replace all occurrences."""
        content = "foo bar\nfoo bar\nfoo bar"
        result = replace_content(content, "foo bar", "replaced", replace_all=True)

        assert result.content == "replaced\nreplaced\nreplaced"

    def test_no_change_error(self) -> None:
        """old_string == new_string should raise error."""
        with pytest.raises(ValueError, match="different"):
            replace_content("hello world", "hello", "hello")

    def test_not_found_has_fuzzy_match(self) -> None:
        """Not found error should include fuzzy match suggestion."""
        content = "def hello_world():\n    return True"
        result = try_replace_content(
            content, "def hello_word():\n    return True", "new"
        )

        assert not result.success
        assert result.error_type == "not_found"
        assert result.closest_match is not None
        assert result.closest_match.similarity > 0.8

    @pytest.mark.parametrize(
        ("content", "old"),
        [
            ("hello", "hallo"),
            ("hello12345", "hallo12346"),
            ("hello1234567890", "hallo1234667891"),
        ],
    )
    def test_not_found_fuzzy_match_at_exact_threshold(
        self, content: str, old: str
    ) -> None:
        """Exact 0.8 similarity matches must not be dropped when max_len is a multiple of 5."""
        result = try_replace_content(content, old, "replacement")

        assert not result.success
        assert result.error_type == "not_found"
        assert result.closest_match is not None
        assert result.closest_match.similarity == pytest.approx(0.8)


def _replace(content: str, old: str, new: str, **kwargs: Any) -> list[int] | str:
    """The new content, or the lines of the matches (none if there is no match)."""
    result = try_replace_content(content, old, new, **kwargs)
    if result.result:
        return result.result.content
    assert result.retryable
    return result.locations or []


class TestAmbiguousMatches:
    """Several matches are an error without `line_hint` or `replace_all`."""

    def test_exact_matches_with_other_indentation(self) -> None:
        """The second one was replaced, as a whole line it is unique."""
        content = "def a():\n    return None\n\nif b:\n        return None\n"
        assert _replace(content, "return None", "return 1") == [2, 5]
        expected = "def a():\n    return None\n\nif b:\n        return 1\n"
        assert _replace(content, "return None", "return 1", line_hint=5) == expected

    def test_part_of_a_line_and_whole_line(self) -> None:
        assert _replace("x = 1\nx = 10\n", "x = 1", "x = 2") == [1, 2]

    def test_matches_that_differ_in_whitespace(self) -> None:
        """The first one was replaced, also with a hint, and only that with replace_all."""
        content = "if a:\n    x = 1\n    y = 2\nif b:\n        x = 1\n        y = 2\n"
        old, new = "x = 1\ny = 2", "z"
        assert _replace(content, old, new) == [2, 5]
        expected = "if a:\n    x = 1\n    y = 2\nif b:\nz\n"
        assert _replace(content, old, new, line_hint=6) == expected
        assert _replace(content, old, new, replace_all=True) == "if a:\nz\nif b:\nz\n"

    def test_overlapping_matches(self) -> None:
        assert _replace("  x\nx\n  x\n", "x \nx ", "y") == [1, 2]
        assert _replace("  x\nx\n  x\n", "x \nx ", "y", replace_all=True) == "y\n  x\n"

    def test_similar_blocks(self) -> None:
        """The first of the equally similar blocks was replaced."""
        content = "f(\n  a = 11\n)\nf(\n  a = 12\n)\n"
        old = "f(\n  a = 19\n)"
        assert _replace(content, old, "NEW") == [1, 4]
        assert _replace(content, old, "NEW", line_hint=5) == "f(\n  a = 11\n)\nNEW\n"
        # they are not the same: one text can't replace both
        assert _replace(content, old, "NEW", replace_all=True) == [1, 4]
        assert _replace(content, old, "NEW", replace_all=True, line_hint=5) == [1, 4]
        content = "f(\n  a = 11\n)\n  f(\n    a = 11\n  )\n"
        assert _replace(content, old, "NEW", replace_all=True) == "NEW\nNEW\n"

    def test_second_block_does_not_lower_the_threshold(self) -> None:
        old = "start\n  abczzzzzzz\nend"
        assert _replace("start\n  abcdefghij\nend\n", old, "NEW") == []
        content = "start\n  aaaaaaaaaa\nend\nstart\n  abcdefghij\nend\n"
        assert _replace(content, old, "NEW") == []


class TestBlockLength:
    """A block between two matching lines must not be much longer or shorter than old_string."""

    def test_typo_in_a_block_with_an_inner_brace(self) -> None:
        """The first `}` counted as the end: the rest of the function stayed behind."""
        content = "fn f() {\n    if a {\n        x();\n    }\n    y(1);\n    z();\n}\n"
        old, new = content.replace("y(1)", "y(2)").strip(), "fn f() {}"
        assert _replace(content, old, new) == "fn f() {}\n"

    def test_lines_that_old_string_leaves_out_are_kept(self) -> None:
        """They were deleted."""
        steps = "".join(f"    step_{i}()\n" for i in range(20))
        content = f"def load(p):\n    data = read(p)\n{steps}    return data\n"
        old = "def load(p):\n    data = read_all(p)\n    return data"
        assert _replace(content, old, "NEW") == []
        content = "def f():\n    a = 1\n    b = 2\n    c = 3\n    return a\n"
        assert _replace(content, content.replace("    b = 2\n", ""), "NEW") == []

    @pytest.mark.parametrize("count", [1, 3, 10])
    def test_line_that_old_string_does_not_know_is_kept(self, count: int) -> None:
        """If most lines were the same, one that had changed in the file was overwritten."""
        same = "".join(f"    step_{i}()\n" for i in range(count))
        content = f"def f():\n{same}    timeout = 30  # raised for the slow host\n    return 1\n"
        old = f"def f():\n{same}    log.debug('start')\n    return 1"
        assert _replace(content, old, "NEW") == []
        # a typo or a few different words are fine
        old = f"def f():\n{same}    timeout = 30  # raised for slow hosts\n    return 1"
        assert _replace(content, old, "NEW") == "NEW\n"

    def test_two_lines_and_an_empty_one(self) -> None:
        """Nothing was compared: everything between them was replaced."""
        content = "def f():\n    a = 1\n    b = 2\n    return a\n"
        assert _replace(content, "def f():\n    return a\n\n", "NEW") == []

    def test_blank_lines_do_not_count(self) -> None:
        content = "def f():\n    a = 1\n\n    b = 2\n    return a\n"
        assert (
            _replace(content, "def f():\n    a = 1\n    b = 2\n    return a", "NEW")
            == "NEW\n"
        )


class TestBlankLinesAroundOldString:
    """A blank first line was the only thing compared at the start of a block."""

    CONTENT = "a = 1\n\n\ndef load(path):\n    data = read(path)\n    return data\n\n\nx = 1\n"

    @pytest.mark.parametrize("blank_lines", ["\n", "\n\n", "  \n"])
    @pytest.mark.parametrize("first_line", ["def other(a, b, c):", "SECRET = save()"])
    def test_unrelated_line_is_kept(self, blank_lines: str, first_line: str) -> None:
        """The line in place of the first one was deleted."""
        content = "a = 1\n\n\nSECRET = load()\n\n\ndef f():\n    x\n"
        old = f"{blank_lines}{first_line}\n\ndef f():\n"
        assert _replace(content, old, f"{blank_lines}def f(a):\n") == []

    @pytest.mark.parametrize(
        "old", ["\ndef store(p):\n    data = 1\n    return data", "\n}\n  b\n  c\nend"]
    )
    def test_first_line_has_to_be_there(self, old: str) -> None:
        """Without it, the block would start with the second line."""
        content = "x\n\n    data = 1\n    return data\n\n  b\n  c\nend\n"
        assert _replace(content, old, "NEW") == []

    def test_similar_block(self) -> None:
        """Only the first line tells it from the one that old_string means."""
        old = "\ndef load_all(paths):\n    data = read(path)\n    return data"
        assert _replace(self.CONTENT, old, "NEW") == []

    @pytest.mark.parametrize("count", [1, 2, 3])
    @pytest.mark.parametrize("typo", ["def laod(path):", "def load(path)", "dta = "])
    def test_typo(self, count: int, typo: str) -> None:
        """Each of the two blank lines in the file counted as a place."""
        blank_lines = "\n" * count
        old = f"{blank_lines}def load(path):\n    data = read(path)\n    return data\n"
        if typo.startswith("def"):
            old = old.replace("def load(path):", typo)
        else:
            old = old.replace("data = ", typo)
        result = replace_content(self.CONTENT, old, f"{blank_lines}NEW")
        assert result.strategy == "block_anchor"
        assert result.content.startswith("a = 1\n" + "\n" * max(count, 2) + "NEW\n")

    @pytest.mark.parametrize("kwargs", [{"replace_all": True}, {"line_hint": 9}])
    def test_same_block_with_fewer_blank_lines(self, kwargs: dict[str, Any]) -> None:
        """The second one was also found within the first one."""
        block = "def f():\n    x = 1\n    return x\n"
        content = f"a\n\n\n{block}b\n\n{block}"
        old = "\n\ndef f():\n    x = 2\n    return x"
        expected = {
            "replace_all": "a\n\n\nNEW\nb\n\n\nNEW\n",
            "line_hint": f"a\n\n\n{block}b\n\n\nNEW\n",
        }
        assert (
            _replace(content, old, "\n\nNEW", **kwargs) == expected[next(iter(kwargs))]
        )

    @pytest.mark.parametrize("before", ["\n", "\n\n"])
    @pytest.mark.parametrize("after", ["", "\n", "\n\n"])
    def test_other_whitespace(self, before: str, after: str) -> None:
        """Blank lines around the text took the place of the one that is missing in it."""
        content = f"x\n{before}foo(a, b)\nbar\n{after}y\n"
        expected = f"x\n{before}NEW\n{after}y\n"
        assert _replace(content, "foo( a, b )\n\nbar", "NEW") == expected
        assert _replace(content, "\nfoo( a, b )\nbar", "\nNEW") == expected

    def test_blank_line_instead_of_a_brace(self) -> None:
        """It counted as a line with a typo: the brace was deleted."""
        content = "a {\n  b\n}\n  c\n  d\n  e\nend\n"
        assert _replace(content, "a {\n  b\n\n  c\n  d\n  e\nend\n", "NEW") == []


class TestBlankOldString:
    """Blank text was trimmed to an empty one, which matches everywhere."""

    @pytest.mark.parametrize("content", ["abc\ndef\n", "äbc\n", "a\n\nb\n"])
    @pytest.mark.parametrize("kwargs", [{}, {"replace_all": True}, {"line_hint": 2}])
    def test_not_found(self, content: str, kwargs: dict[str, Any]) -> None:
        assert _replace(content, "\t", "    ", **kwargs) == []

    def test_exact_match(self) -> None:
        assert (
            _replace("\tabc\n\tdef\n", "\t", "  ", replace_all=True) == "  abc\n  def\n"
        )
        assert _replace("a\n\n\nb\n", "\n\n\n", "\n") == "a\nb\n"


class TestLineBreaks:
    """Matches that a fuzzy strategy found without the line breaks around them."""

    @pytest.mark.parametrize(
        ("old", "new", "expected"),
        [
            # the line break of old_string stayed as well
            ("if a:\n  b()\n", "if a:\n    d()\n", "if a:\n    d()\nc()\n"),
            ("if a:\n  b()\n", "", "c()\n"),
            ("if a:\n  b()\n\n", "x\n\n", "x\n\nc()\n"),
            # without one in new_string it is needed
            ("if a:\n  b()\n", "x", "x\nc()\n"),
            ("if a:\n  b()", "x", "x\nc()\n"),
            ("if a:\n  b()", "x\n", "x\n\nc()\n"),
        ],
    )
    def test_line_break_at_the_end(self, old: str, new: str, expected: str) -> None:
        assert _replace("if a:\n    b()\nc()\n", old, new) == expected

    def test_blank_line_at_the_start(self) -> None:
        content = "a\n    foo()\nb\n"
        assert _replace(content, "\nfoo()\n", "\n    bar()\n") == "a\n    bar()\nb\n"
        assert _replace(content, "\nfoo()\n", "") == "a\nb\n"

    def test_whole_content(self) -> None:
        assert _replace("f( a )\n", "f(a)", "g") == "g\n"

    def test_cut_off_whitespace_means_a_whole_line(self) -> None:
        """`x = 5` was replaced in the middle of the line."""
        assert _replace("index = 5\n", "  x = 5\n", "  x = 6\n") == []
        assert _replace("x = 50\n", "\nx = 5\n", "\nx = 6\n") == []

    def test_end_line(self) -> None:
        for old in ("b\nc\n", " b\n c\n", "b\nc"):
            result = replace_content("a\nb\nc\nd\n", old, "x\n")
            assert (result.start_line, result.end_line) == (2, 3)


class TestTryReplaceContent:
    """Tests for try_replace_content function."""

    def test_try_replace_success(self) -> None:
        """Successful replacement should return truthy result."""
        result = try_replace_content("hello world", "world", "universe")

        assert result.success
        assert bool(result)
        assert result.result is not None
        assert result.result.content == "hello universe"
        assert result.error is None
        assert not result.retryable

    def test_try_replace_not_found(self) -> None:
        """Not found should return falsy result with error details."""
        result = try_replace_content("hello world", "missing", "new")

        assert not result.success
        assert not bool(result)
        assert result.result is None
        assert result.error_type == "not_found"
        assert result.error is not None
        assert result.retryable  # Should be retryable

    def test_try_replace_multiple_matches(self) -> None:
        """Multiple matches should return falsy result with locations."""
        result = try_replace_content("foo\nbar\nfoo", "foo", "replaced")

        assert not result.success
        assert result.error_type == "multiple_matches"
        assert result.locations == [1, 3]
        assert result.retryable  # Should be retryable

    def test_try_replace_no_change_not_retryable(self) -> None:
        """No change error (same old/new) should NOT be retryable."""
        result = try_replace_content("hello world", "hello", "hello")

        assert not result.success
        assert result.error_type == "no_change"
        assert not result.retryable  # Programming error, not retryable


class TestRetryableError:
    """Tests for RetryableError exception."""

    def test_not_found_raises_retryable_error(self) -> None:
        """Not found should raise RetryableError, not ValueError."""
        with pytest.raises(RetryableError) as exc_info:
            replace_content("hello world", "missing text", "new text")

        # Check the error message is helpful
        assert "not found" in str(exc_info.value).lower()

    def test_multiple_matches_raises_retryable_error(self) -> None:
        """Multiple matches should raise RetryableError, not ValueError."""
        with pytest.raises(RetryableError) as exc_info:
            replace_content("foo\nbar\nfoo", "foo", "replaced")

        assert "multiple" in str(exc_info.value).lower()

    def test_no_change_raises_value_error(self) -> None:
        """Same old/new string should raise ValueError (not retryable)."""
        with pytest.raises(ValueError, match="different"):
            replace_content("hello world", "hello", "hello")

    def test_empty_string_raises_retryable_error(self) -> None:
        """Empty string should raise RetryableError."""
        with pytest.raises(RetryableError, match="cannot be empty"):
            replace_content("hello world", "", "new")

    def test_retryable_error_is_exception(self) -> None:
        """RetryableError should be a proper Exception subclass."""
        assert issubclass(RetryableError, Exception)

        # Should be catchable as Exception
        try:
            replace_content("content", "not found", "new")
        except Exception as e:
            assert isinstance(e, RetryableError)


def test_replace_result_repr_with_multibyte_text() -> None:
    """repr must not panic when truncating non-ASCII matched text."""
    result = replace_content("€" * 60 + "\n", "€" * 60, "x")
    assert repr(result).endswith("...')")


class TestEscapeNormalized:
    """Text whose line breaks and quotes were escaped once too often."""

    def test_escaped_backslash_is_not_the_start_of_another_escape(self) -> None:
        content = replace_content('p = "C:\\new"\n', 'p = "C:\\\\new"', "p = None").content
        assert content == "p = None\n"

        # A backslash at the end of a line is not what `\\n` stands for
        result = try_replace_content("one\\\ntwo\n", "one\\\\ntwo", "x")
        assert result.error_type == "not_found"

    @pytest.mark.parametrize(
        ("content", "old", "new", "expected"),
        [
            # All of it was escaped once too often
            (
                "def f():\n    a = 1\n    return a\n",
                "    a = 1\\n    return a",
                "    a = 2\\n    return a + 1",
                "def f():\n    a = 2\n    return a + 1\n",
            ),
            ('print("hi")\n', 'print(\\"hi\\")', 'print(\\"bye\\\\n\\")', 'print("bye\\n")\n'),
            # Only the quotes: the line breaks are real, so `\\n` belongs to the code
            (
                'print("hi")\nx = 1\n',
                'print(\\"hi\\")\nx = 1',
                'print(\\"a\\nb\\")\nx = 2',
                'print("a\\nb")\nx = 2\n',
            ),
        ],
    )
    def test_new_string_is_unescaped_like_old_string(
        self, content: str, old: str, new: str, expected: str
    ) -> None:
        result = replace_content(content, old, new)
        assert result.strategy == "escape_normalized"
        assert result.content == expected

    def test_escapes_of_the_file_are_not_lost(self) -> None:
        content = 'msg = "say \\"hi\\" now"\n'
        old = 'msg = "say "hi" now"'

        result = try_replace_content(content, old, 'msg = "say "bye" now"')
        assert result.error_type == "not_found"
        assert result.closest_match is not None
        assert result.closest_match.text == content.rstrip()

        # Nothing to escape in the new text
        assert replace_content(content, old, "msg = None").content == "msg = None\n"
