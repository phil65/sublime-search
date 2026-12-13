# Replacing text

--8<-- "README.md:replace"

## Good to know

- `new_string` is inserted as given. A match that was found with another indentation does not change the
  indentation of the new text.
- CRLF and LF are treated as equal. If all line endings of `content` are CRLF, the result has CRLF too.
- With `replace_all=True`, `start_line` and `end_line` are those of the first occurrence.
- Line numbers start at 1.
