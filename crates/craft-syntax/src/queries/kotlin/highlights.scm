; Later patterns win.

(identifier) @variable
((identifier) @type
  (#match? @type "^[A-Z]"))
((identifier) @constant
  (#match? @constant "^[A-Z][A-Z0-9_]+$"))

(navigation_expression (identifier) @property .)
(class_parameter (identifier) @property)
(parameter . (identifier) @variable.parameter)
(enum_entry (identifier) @constant)

(user_type (identifier) @type)
(class_declaration name: (identifier) @type)
(object_declaration name: (identifier) @type)
(type_alias type: (identifier) @type)
(type_parameter (identifier) @type)
((user_type (identifier) @type.builtin)
  (#any-of? @type.builtin
    "Any" "Array" "Boolean" "Byte" "Char" "Double" "Float" "Int" "List" "Long"
    "Map" "Nothing" "Set" "Short" "String" "Unit"))

(package_header (qualified_identifier (identifier) @module))
(import (qualified_identifier (identifier) @module))

(function_declaration name: (identifier) @function)
(call_expression . (identifier) @function)
(call_expression . (navigation_expression (identifier) @function.method .))

(annotation) @attribute
(file_annotation) @attribute
(label) @label
(this_expression) @variable.builtin
(super_expression) @variable.builtin

(number_literal) @number
(float_literal) @number
((identifier) @constant.builtin
  (#any-of? @constant.builtin "true" "false" "null"))

(string_literal) @string
(multiline_string_literal) @string
(character_literal) @string
(escape_sequence) @escape
(interpolation) @embedded
(interpolation [ "$" "${" "}" ] @punctuation.special)

[
  "abstract" "actual" "annotation" "as" "as?" "by" "catch" "class" "companion"
  "const" "constructor" "crossinline" "data" "do" "else" "enum" "expect"
  "external" "final" "finally" "for" "fun" "get" "if" "import" "in" "infix"
  "init" "inline" "inner" "interface" "internal" "is" "lateinit" "noinline"
  "object" "open" "operator" "out" "override" "package" "private" "protected"
  "public" "return" "sealed" "set" "suspend" "tailrec" "throw" "try"
  "typealias" "val" "var" "vararg" "when" "where" "while" "!in" "!is"
] @keyword
(return_expression "return@" @keyword)

[
  "!" "!=" "!==" "%" "%=" "&&" "*" "*=" "+" "++" "+=" "-" "--" "-=" "->" ".."
  "..<" "/" "/=" "<" "<=" "=" "==" "===" ">" ">=" "?" "?:" "||" "!!"
] @operator
[ "." "," ":" "::" ";" "?." ] @punctuation.delimiter
[ "(" ")" "[" "]" "{" "}" ] @punctuation.bracket

(line_comment) @comment
(block_comment) @comment
(shebang) @comment
