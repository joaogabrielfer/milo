; Milo highlights.
;
; Order matters: when several patterns capture the same node, the LAST one
; wins. General fallbacks come first, and specific rules override them.

; ---------------------------------------------------------------------------
; Fallbacks
; ---------------------------------------------------------------------------

(identifier) @variable

; In expressions and patterns a PascalCase name is a constructor (`None`,
; `Circle r`). Inside type positions `qualified_upper` overrides it to @type.
(upper_identifier) @constructor

(type_variable) @type.parameter

; ---------------------------------------------------------------------------
; Comments
; ---------------------------------------------------------------------------

(line_comment) @comment @spell
(block_comment) @comment @spell
(doc_comment) @comment.documentation @spell

; ---------------------------------------------------------------------------
; Keywords
; ---------------------------------------------------------------------------

[
  "case"
  "of"
  "with"
  "if"
  "then"
  "else"
] @keyword.conditional

[
  "for"
  "in"
] @keyword.repeat

[
  "use"
  "import"
  "except"
] @keyword.import

[
  "and"
  "or"
  "not"
  "is"
  "as"
] @keyword.operator

"implicit" @keyword
(module_keyword) @keyword
(self_keyword) @variable.builtin

; `\x => …` introduces a function.
(lambda_expression "\\" @keyword.function)

"todo" @keyword.exception

; ---------------------------------------------------------------------------
; Literals
; ---------------------------------------------------------------------------

(integer) @number
(float) @number.float
(atom) @string.special.symbol
(hole) @variable.builtin
(unit) @constant.builtin

; Only the text of a string is @string: code inside `$( … )` keeps its own
; highlighting instead of inheriting the string colour.
(string "\"" @string)
(string_content) @string
(escape_sequence) @string.escape

((upper_identifier) @boolean
  (#any-of? @boolean "True" "False"))

; ---------------------------------------------------------------------------
; Operators and punctuation
; ---------------------------------------------------------------------------

[
  "?:"
  ":>"
  ":"
  "->"
  "=>"
  "|"
  "&"
  ".."
  "..="
  "..<"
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
  "??"
] @operator

; Definition operators: `::` (type), `::=` (type + constructors), `:=`
; (inferred), `=` (checked).
[
  "::="
  "::"
  ":="
  "="
] @operator

; Error operators stand out from arithmetic.
[
  "?"
  "?!"
  "!!"
] @keyword.exception

(difference_type "\\" @operator)

(operator_ref
  "(" @punctuation.bracket
  ")" @punctuation.bracket) @operator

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

; `$( … )` inside strings (after the bracket rule, so it wins).
(string_interpolation
  "$(" @punctuation.special
  ")" @punctuation.special)

; ---------------------------------------------------------------------------
; Types
; ---------------------------------------------------------------------------

; Any PascalCase name reached through a type is a type...
(qualified_upper (upper_identifier) @type)
(type_param (upper_identifier) @type.parameter)
(signature_member name: (upper_identifier) @type)
(declaration name: (upper_identifier) @type)

; ...except where a constructor stands: heads, variants, and patterns.
(type_definition name: (upper_identifier) @type.definition)
(quick_enum_definition name: (upper_identifier) @type.definition)
(constructor_head name: (upper_identifier) @constructor)
(constructor_variant name: (upper_identifier) @constructor)
(constructor_pattern constructor: (qualified_upper (upper_identifier) @constructor))

; Module qualifiers: `geo.Circle`, `std.list.List`.
(qualified_upper (identifier) @module)

; Built-in types are never constructors, so they read as types everywhere,
; including `x is Int` and `| Float as f =>`.
((upper_identifier) @type.builtin
  (#any-of? @type.builtin
    "Int" "Float" "Number" "String" "Bool" "Atom" "Any" "Void" "Type"
    "LinearType" "List" "Option" "Nullable" "Result" "Status" "Fallible"
    "Range" "I8" "I16" "I32" "I64" "U8" "U16" "U32" "U64" "F32" "F64"))

((upper_identifier) @boolean
  (#any-of? @boolean "True" "False"))

; ---------------------------------------------------------------------------
; Modules
; ---------------------------------------------------------------------------

(use_statement target: (module_path (identifier) @module))
(use_statement alias: (identifier) @module)
(use_pick name: (identifier) @variable)
(use_pick alias: (identifier) @variable)

; `lib := import "./lib.milo"` binds a module.
(definition
  name: (identifier) @module
  body: (import_expression))

; `std` and the modules right under it.
((identifier) @module.builtin
  (#eq? @module.builtin "std"))
(field_expression
  target: (identifier) @module.builtin
  field: (identifier) @module
  (#eq? @module.builtin "std"))

; ---------------------------------------------------------------------------
; Attributes and metadata
; ---------------------------------------------------------------------------

(attribute "@" @attribute)
(attribute path: (attr_path) @attribute)
(attribute path: (attr_path (_) @attribute))
(module_attribute "@module" @attribute)
(module_attribute path: (attr_path) @attribute)
(module_attribute path: (attr_path (_) @attribute))
(meta_expression ".@" @attribute)
(meta_expression path: (attr_path (_) @attribute))

; ---------------------------------------------------------------------------
; Definitions
; ---------------------------------------------------------------------------

; A definition binds a value unless it takes parameters or its body is a
; lambda. `odd := is_odd 1000` is a variable; `double x := x * 2` is a function.
(definition name: (identifier) @variable)
(definition
  name: (identifier) @function
  param: (_))
(definition
  name: (identifier) @function
  implicits: (implicit_params))
(definition
  name: (identifier) @function
  body: (lambda_expression))
(definition
  name: (identifier) @function
  type: (function_type))
(definition
  name: (identifier) @module
  body: (import_expression))

; Declarations: `area: Shape -> Float` names a function.
(declaration name: (identifier) @variable)
(declaration
  name: (identifier) @function
  type: (function_type))

; Module members are fields; members that take parameters are functions.
(module_member (definition name: (identifier) @property))
(module_member
  (definition
    name: (identifier) @function.method
    param: (_)))
(module_member
  (definition
    name: (identifier) @function.method
    body: (lambda_expression)))
(module_member pun: (module_path (identifier) @property .))

(signature_member name: (identifier) @property)
(signature_member
  name: (identifier) @function.method
  type: (function_type))

; ---------------------------------------------------------------------------
; Parameters
; ---------------------------------------------------------------------------

(definition param: (identifier) @variable.parameter)
(definition param: (typed_pattern pattern: (identifier) @variable.parameter))
(definition param: (tuple_pattern (identifier) @variable.parameter))
(definition param: (tuple_pattern (typed_pattern pattern: (identifier) @variable.parameter)))
(definition param: (list_pattern (identifier) @variable.parameter))
(definition param: (parenthesized_pattern (constructor_pattern (identifier) @variable.parameter)))
(definition param: (parenthesized_pattern (as_pattern name: (identifier) @variable.parameter)))
(lambda_expression param: (identifier) @variable.parameter)
(lambda_expression param: (typed_pattern pattern: (identifier) @variable.parameter))
(lambda_expression param: (tuple_pattern (identifier) @variable.parameter))
(lambda_expression param: (tuple_pattern (typed_pattern pattern: (identifier) @variable.parameter)))
(lambda_expression param: (list_pattern (identifier) @variable.parameter))
(lambda_expression param: (parenthesized_pattern (constructor_pattern (identifier) @variable.parameter)))
(lambda_expression param: (parenthesized_pattern (as_pattern name: (identifier) @variable.parameter)))
(module_pattern_field name: (identifier) @variable.parameter)

; Implicit parameters: `.{S: Showable 'T}`.
(implicit_params (signature_member name: (_) @variable.parameter))

; Named implicit arguments: `show.{S = alt}`.
(implicit_arg name: (_) @variable.parameter)

; Fields
(field_expression field: (identifier) @property)
(constructor_param name: (identifier) @property)

; `S.show`: an uppercase name with members is an implicit module parameter.
(field_expression target: (upper_identifier) @variable.parameter)
(field_expression
  target: (identifier) @module.builtin
  field: (identifier) @module
  (#eq? @module.builtin "std"))

; ---------------------------------------------------------------------------
; Calls
; ---------------------------------------------------------------------------

; `f x`, `m.f x`, `f.{S = s} x`
(call_expression function: (identifier) @function.call)
(call_expression function: (field_expression field: (identifier) @function.call))
(call_expression
  function: (implicit_application target: (identifier) @function.call))
(call_expression
  function: (implicit_application
    target: (field_expression field: (identifier) @function.call)))
(call_expression function: (upper_identifier) @constructor)

; Pipes call their function side: `x |> f`, `f <| x`.
(binary_expression
  operator: "|>"
  right: (identifier) @function.call)
(binary_expression
  operator: "|>"
  right: (field_expression field: (identifier) @function.call))
(binary_expression
  left: (identifier) @function.call
  operator: "<|")
(binary_expression
  left: (field_expression field: (identifier) @function.call)
  operator: "<|")

; Composition: both sides are functions.
(binary_expression
  left: (identifier) @function.call
  operator: [">>" "<<"])
(binary_expression
  operator: [">>" "<<"]
  right: (identifier) @function.call)
(binary_expression
  left: (field_expression field: (identifier) @function.call)
  operator: [">>" "<<"])
(binary_expression
  operator: [">>" "<<"]
  right: (field_expression field: (identifier) @function.call))

; Built-ins from the prelude.
(call_expression
  function: (identifier) @function.builtin
  (#any-of? @function.builtin "panic" "print" "println" "eprintln"))

; Constructors used as values stay constructors (`map Some xs`).
((upper_identifier) @boolean
  (#any-of? @boolean "True" "False"))
