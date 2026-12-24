; Later patterns win. The upstream query lists them the other way round.

(comment) @comment
(escape_sequence) @escape
[
  (null)
  (true)
  (false)
] @constant.builtin
(number) @number
(string) @string
(pair
  key: (_) @string.special.key)
