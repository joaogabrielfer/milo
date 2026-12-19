; Comments
(line_comment) @comment
(block_comment) @comment
(doc_comment) @comment.documentation

; Keywords
[
  "case"
  "of"
  "with"
  "if"
  "then"
  "else"
  "is"
  "for"
  "in"
  "use"
  "import"
  "implicit"
  "except"
  "as"
  "and"
  "or"
  "not"
] @keyword

"todo" @keyword.exception
(self_keyword) @variable.builtin
(module_keyword) @keyword

; Attributes & Metadata
(attribute "@" @attribute)
(attribute path: (attr_path) @attribute)
(module_attribute "@module" @attribute)
(module_attribute path: (attr_path) @attribute)
(meta_expression ".@" @attribute path: (attr_path) @attribute)

; Types, Constructors, Type Variables (general fallbacks first; specific rules override)
(upper_identifier) @type
(type_variable) @type.parameter
(type_definition name: (upper_identifier) @type.definition)
(quick_enum_definition name: (upper_identifier) @type.definition)
(constructor_head name: (upper_identifier) @constructor)
(constructor_variant name: (upper_identifier) @constructor)
(constructor_pattern constructor: (_) @constructor)
(call_expression function: (upper_identifier) @constructor)
((upper_identifier) @boolean
  (#any-of? @boolean "True" "False"))

; Functions, Fields & Parameters
(field_expression field: (identifier) @property)
(signature_member name: (identifier) @property)
(module_pattern_field name: (identifier) @variable.parameter)
(definition name: (identifier) @function)
(declaration name: (identifier) @function)
(call_expression function: (identifier) @function.call)
(call_expression function: (field_expression field: (identifier) @function.call))

; Literals & Atoms
(integer) @number
(float) @number.float
(string) @string
(escape_sequence) @string.escape
(string_interpolation) @none
(string_interpolation "$(" @punctuation.special ")" @punctuation.special)
(atom) @string.special.symbol
(hole) @variable.builtin
(unit) @constant.builtin

; Operators
[
  "::="
  "::"
  ":="
  "="
  "?:"
  ":>"
  ":"
  "->"
  "=>"
  "\\"
  "|"
  "&"
  ".."
  "..="
  "..<"
  "?"
  "?!"
  "!!"
  "??"
  "|>"
  "<|"
  ">>"
  "<<"
  "+"
  "-"
  "*"
  "/"
  "%"
  "<>"
  "=="
  "!="
  "<"
  "<="
  ">"
  ">="
] @operator

; Delimiters
[
  "("
  ")"
  "{"
  "}"
  "["
  "]"
  ".{"
] @punctuation.bracket

[
  ";"
  ","
  "."
] @punctuation.delimiter
