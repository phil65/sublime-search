# Streaming matcher

--8<-- "README.md:streaming"

## How it matches

- The text is compared line by line, without leading and trailing whitespace. Lines that are at least 80 %
  equal (by characters) count as a match, so typos don't matter much.
- `push()` only looks at complete lines. The rest is kept until its line break arrives or `finish()` is called.
- `push()` returns the first match if there are several equally good ones and no line hint.
  `select_best_match()` returns `None` in that case, and `finish()` returns all of them.
- A line hint may be off by up to 200 lines. Line numbers start at 1.
- `MatchRange.start` and `.end` are byte offsets in the UTF-8 text with LF line endings: use
  `matcher.get_text(match)` rather than slicing the string.
- Use one matcher per thread: concurrent calls raise `RuntimeError`.
