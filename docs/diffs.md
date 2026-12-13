# Applying diffs

--8<-- "README.md:diffs"

## The format

Every line starts with a space (context), `-` (removed) or `+` (added). An empty line without the leading
space, or any other text, ends a hunk.

- A hunk needs at least one context or removed line to be found; one with only added lines is skipped and
  counts as failed.
- Lines starting with `---` or `+++` are always taken for headers.

## Partly applied diffs

If some hunks can be applied and others can't, `apply_diff_hunks` returns without an error, with the good
ones applied. Check `result.all_applied` (the result itself is false in that case, too); each failed entry of
`result.hunk_results` has an `error` with the reason.
