; Later patterns win. The upstream query lists them the other way round.

(comment) @comment
[
  (true)
  (false)
  (nil)
  (iota)
] @constant.builtin
[
  (int_literal)
  (float_literal)
  (imaginary_literal)
] @number
(escape_sequence) @escape
[
  (interpreted_string_literal)
  (raw_string_literal)
  (rune_literal)
] @string
[
  "break"
  "case"
  "chan"
  "const"
  "continue"
  "default"
  "defer"
  "else"
  "fallthrough"
  "for"
  "func"
  "go"
  "goto"
  "if"
  "import"
  "interface"
  "map"
  "package"
  "range"
  "return"
  "select"
  "struct"
  "switch"
  "type"
  "var"
] @keyword
[
  "--"
  "-"
  "-="
  ":="
  "!"
  "!="
  "..."
  "*"
  "*"
  "*="
  "/"
  "/="
  "&"
  "&&"
  "&="
  "%"
  "%="
  "^"
  "^="
  "+"
  "++"
  "+="
  "<-"
  "<"
  "<<"
  "<<="
  "<="
  "="
  "=="
  ">"
  ">="
  ">>"
  ">>="
  "|"
  "|="
  "||"
  "~"
] @operator
(identifier) @variable
(field_identifier) @property
(type_identifier) @type
(method_declaration
  name: (field_identifier) @function.method)
(function_declaration
  name: (identifier) @function)
(call_expression
  function: (selector_expression
    field: (field_identifier) @function.method))
(call_expression
  function: (identifier) @function.builtin
  (#match? @function.builtin "^(append|cap|close|complex|copy|delete|imag|len|make|new|panic|print|println|real|recover)$"))
(call_expression
  function: (identifier) @function)
