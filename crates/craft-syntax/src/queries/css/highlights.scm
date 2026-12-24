; Later patterns win. The upstream query lists them the other way round.

[
  "{"
  ")"
  "("
  "}"
] @punctuation.bracket
[
  "#"
  ","
  "."
  ":"
  "::"
  ";"
] @punctuation.delimiter
(unit) @type
(float_value) @number
(integer_value) @number
(color_value) @string.special
(string_value) @string
(important) @keyword
(from) @keyword
(to) @keyword
(at_keyword) @keyword
"@keyframes" @keyword
"@supports" @keyword
"@namespace" @keyword
"@charset" @keyword
"@import" @keyword
"@media" @keyword
(function_name) @function
(attribute_name) @attribute
(pseudo_class_selector (class_name) @attribute)
(pseudo_element_selector (tag_name) @attribute)
(feature_name) @property
(property_name) @property
(namespace_name) @property
(id_name) @property
(class_name) @property
((plain_value) @variable
 (#match? @variable "^--"))
((property_name) @variable
 (#match? @variable "^--"))
(attribute_selector (plain_value) @string)
"only" @operator
"not" @operator
"or" @operator
"and" @operator
"*=" @operator
"$=" @operator
"~=" @operator
"|=" @operator
"^=" @operator
"=" @operator
"/" @operator
"*" @operator
"-" @operator
"+" @operator
">" @operator
"~" @operator
(universal_selector) @tag
(nesting_selector) @tag
(tag_name) @tag
(comment) @comment
