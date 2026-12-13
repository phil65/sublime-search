# Fuzzy matching

--8<-- "README.md:fuzzy"

A string matches if it contains all characters of the pattern in the same order. `fuzzy_match` and
`get_best_matches` ignore case, and an empty pattern matches nothing there.

## The score

A higher score is a better match; scores are only comparable for the same pattern. The keyword arguments of
`fuzzy_match` change how it is made up:

| Argument | Default | Added for |
|---|---|---|
| `adj_bonus` | 5 | a match right after the previous one |
| `sep_bonus` | 10 | a match at the start of the string, or after `_` or a space |
| `camel_bonus` | 10 | a match on an uppercase letter that follows a lowercase one |
| `lead_penalty` | -3 | each character before the first match |
| `max_lead_penalty` | -9 | the limit of `lead_penalty` in total |
| `unmatched_penalty` | -1 | each character that is not matched |
