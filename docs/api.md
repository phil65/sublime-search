# API reference

Everything is imported from `sublime_search`. The package has type stubs with the full signatures and
docstrings.

## Functions

--8<-- "README.md:functions"

## Classes

--8<-- "README.md:classes"

The attributes are read-only.

### `StreamingFuzzyMatcher`

| | |
|---|---|
| `StreamingFuzzyMatcher(source_text)` | the text to search in |
| `push(chunk, line_hint=None)` | add text to look for; the best `MatchRange` so far, or `None` |
| `finish()` | handle an unfinished last line; all matches as a list |
| `select_best_match()` | the only match, or the one closest to the line hint, or `None` |
| `get_text(match_range)` | the matched text |
| `query_lines`, `source_lines` | the lines received so far, and the lines of the source |

### `TryReplaceResult`

| | |
|---|---|
| `success` | also the truth value of the object |
| `result` | the `ReplaceResult`, or `None` |
| `error`, `error_type` | the message, and `"not_found"`, `"multiple_matches"`, `"no_change"`, `"invalid_text"` (a string with single surrogates) or `"internal_error"` |
| `retryable` | true for `"not_found"` and `"multiple_matches"` |
| `closest_match` | for `"not_found"`: a `FuzzyMatchInfo` if something similar exists |
| `locations` | for `"multiple_matches"`: the line numbers |

### `FuzzyMatchInfo`

| | |
|---|---|
| `similarity` | 0.0 to 1.0 |
| `start_line`, `end_line`, `text` | where and what it is |
| `diff` | the differences between the text searched for and this one |
