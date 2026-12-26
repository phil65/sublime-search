# Applying diffs

--8<-- "README.md:diffs"

## The format

Every line starts with a space (context), `-` (removed) or `+` (added). An empty line without the leading
space, or any other text, ends a hunk.

- A hunk needs at least one context or removed line to be found; one with only added lines is skipped and
  counts as failed.
- A hunk matches whole lines: `-import os` is not applied to `import os.path`. Another indentation is fine.
- Removed lines go with their line break.
- The lines of a hunk are those of the file before the diff. They are only looked for in the text that an earlier
  hunk wrote if they are nowhere else.
- File headers (`--- a/file`, then `+++ b/file`) and `@@` lines are skipped, and end a hunk too. A removed line
  whose own text starts with `--`, such as an SQL comment, is not taken for a header.
- `\ No newline at end of file` is skipped: a diff can't add or remove the line break at the end of the file.
- If there are several `<diff>` elements or diff code fences, all of them are used, and the text around them is
  ignored. The opening tag or fence needs a line of its own. The closing one may also be indented or follow the last
  line of the diff directly, but only where the diff ends: in all other lines of the diff, it is the text of the file.

## Partly applied diffs

If some hunks can be applied and others can't, `apply_diff_hunks` returns without an error, with the good
ones applied. Check `result.all_applied` (the result itself is false in that case, too); each failed entry of
`result.hunk_results` has an `error` with the reason.
