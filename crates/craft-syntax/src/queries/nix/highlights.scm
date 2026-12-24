; Later patterns win. The upstream query lists them the other way round.

(interpolation
  "${" @punctuation.special
  (_) @embedded
  "}" @punctuation.special)
(uri_expression) @string.special.uri
[
  (path_expression)
  (hpath_expression)
  (spath_expression)
] @string.special.path
[
  (string_expression)
  (indented_string_expression)
] @string
(identifier) @variable
[
  "("
  ")"
  "["
  "]"
  "{"
  "}"
] @punctuation.bracket
[
  ";"
  "."
  ","
  "="
] @punctuation.delimiter
(inherit_from attrs: (inherited_attrs attr: (identifier) @property) )
(identifier) @property
(binding
  attrpath: (attrpath (identifier)) @property)
(variable_expression (identifier) @variable)
(binary_expression
  operator: _ @operator)
(unary_expression
  operator: _ @operator)
(apply_expression
  function: [
    (variable_expression (identifier)) @function
    (select_expression
      attrpath: (attrpath
        attr: (identifier) @function .))])
(select_expression
  attrpath: (attrpath (identifier)) @property)
(formal
  name: (identifier) @variable.parameter
  "?"? @punctuation.delimiter)
(function_expression
  universal: (identifier) @variable.parameter
)
(dollar_escape) @escape
(escape_sequence) @escape
[
  (integer_expression)
  (float_expression)
] @number
((identifier) @function.builtin
 (#match? @function.builtin "^(__add|__addErrorContext|__all|__any|__appendContext|__attrNames|__attrValues|__bitAnd|__bitOr|__bitXor|__catAttrs|__ceil|__compareVersions|__concatLists|__concatMap|__concatStringsSep|__deepSeq|__div|__elem|__elemAt|__fetchurl|__filter|__filterSource|__findFile|__flakeRefToString|__floor|__foldl'|__fromJSON|__functionArgs|__genList|__genericClosure|__getAttr|__getContext|__getEnv|__getFlake|__groupBy|__hasAttr|__hasContext|__hashFile|__hashString|__head|__intersectAttrs|__isAttrs|__isBool|__isFloat|__isFunction|__isInt|__isList|__isPath|__isString|__length|__lessThan|__listToAttrs|__mapAttrs|__match|__mul|__parseDrvName|__parseFlakeRef|__partition|__path|__pathExists|__readDir|__readFile|__readFileType|__replaceStrings|__seq|__sort|__split|__splitVersion|__storePath|__stringLength|__sub|__substring|__tail|__toFile|__toJSON|__toPath|__toXML|__trace|__traceVerbose|__tryEval|__typeOf|__unsafeDiscardOutputDependency|__unsafeDiscardStringContext|__unsafeGetAttrPos|__zipAttrsWith|abort|baseNameOf|break|derivation|derivationStrict|dirOf|fetchGit|fetchMercurial|fetchTarball|fetchTree|fromTOML|import|isNull|map|placeholder|removeAttrs|scopedImport|throw|toString)$")
 (#is-not? local))
((identifier) @variable.builtin
 (#match? @variable.builtin "^(__currentSystem|__currentTime|__langVersion|__nixPath|__nixVersion|__storeDir|builtins|false|null|true)$")
 (#is-not? local))
[
  "if"
  "then"
  "else"
  "let"
  "inherit"
  "in"
  "rec"
  "with"
  "assert"
  "or"
] @keyword
(comment) @comment
