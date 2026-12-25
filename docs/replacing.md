# Replacing text

--8<-- "README.md:replace"

## Several matches

The first strategy that finds something decides. If it finds several places, also ones that differ only in
whitespace, `RetryableError` lists their lines. `line_hint` picks the closest one, `replace_all=True` replaces
all of them.

Blocks that are only similar to `old_string` (strategies block-anchor and context-aware) count as several matches
unless one of them is clearly the most similar. `replace_all=True` replaces them only if they have the same text.

## What is not replaced

- Lines that `old_string` doesn't mention: if a line in the middle of a block was left out in `old_string`, or has
  changed so much that less than half of it is the same, the text is not found. Blank lines don't matter.
- A block with another first line. After blank lines at the start of `old_string`, it may have a typo.
- Whitespace has to occur exactly: a tab as `old_string` is not found in a file without tabs.

## Good to know

- `new_string` is inserted as given. A match that was found with another indentation does not change the
  indentation of the new text.
- One exception: if `old_string` was only found after undoing escapes (`\n` for a line break, `\"` for a quote),
  `new_string` is unescaped the same way. In the other direction, for escapes that only the file has, a `new_string`
  with quotes or backslashes is refused as not found.
- CRLF and LF are treated as equal. The new text gets the line endings of the lines it replaces, those of all other
  lines stay as they are.
- If `old_string` ends with a line break, but was found with another indentation, its line break is replaced only
  if `new_string` ends with one too (or is empty), so that two lines are never joined.
- With `replace_all=True`, `start_line` and `end_line` are those of the first occurrence.
- Line numbers start at 1. A `line_hint` outside of the file means its first or last line.
