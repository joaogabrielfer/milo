/**
 * @file Tree-sitter grammar for Milo (Core v0)
 * @license MIT
 */

/// <reference types="tree-sitter-cli/dsl" />
// @ts-check

const PREC = {
  DEF: 1,
  CONTROL: 2,
  COALESCE: 3,
  POSTFIX: 4,
  PIPE: 5,
  OR: 6,
  AND: 7,
  CMP: 8,
  RANGE: 9,
  ADD: 10,
  MUL: 11,
  UNARY: 12,
  APP: 13,
  PRIMARY: 14,
  TYPE_FN: 1,
  TYPE_UNION: 2,
  TYPE_INTER: 3,
  TYPE_DIFF: 4,
  TYPE_TUPLE: 5,
  TYPE_APP: 6,
};

module.exports = grammar({
  name: "milo",

  externals: ($) => [
    $.block_comment,
    $._auto_semi,
    $._lbrace,
    $._dot_lbrace,
    $._rbrace,
    $._error_sentinel,
  ],

  extras: ($) => [/[ \t\r\n]+/, $.line_comment, $.block_comment],

  word: ($) => $.identifier,

  conflicts: ($) => [
    [$._primary, $._atom_pattern],
    [$.module_expression, $.signature_type],
    [$.qualified_upper, $._any_ident],
    [$._atom_pattern, $._any_ident],
    [$._primary, $._any_ident],
    [$._primary, $.qualified_upper],
    [$._primary, $._type_atom],
    [$._primary, $.negative_type],
    [$.range_pattern, $.negative_type],
    [$._atom_pattern, $._type_atom],
    [$.module_pattern, $.signature_type],
    [$.type_param, $.qualified_upper],
    [$.type_definition, $._any_ident],
    [$.module_expression, $.module_pattern],
    [$.module_expression, $.module_pattern, $.signature_type],
    [$.list_expression, $.list_pattern],
    [$.module_pattern_field, $._any_ident],
    [$._primary, $._atom_pattern, $._type_atom],
    [$._primary, $.range_pattern],
    [$._atom_pattern, $.range_pattern],
    [$.range_pattern, $._atom_pattern, $._type_atom],
    [$.declaration, $.signature_member],
    [$.definition, $._any_ident],
    [$.definition, $._primary],
    [$.definition, $._primary, $._any_ident],
    [$.definition, $._primary, $._atom_pattern],
    [$.definition, $._primary, $._atom_pattern, $._any_ident],
    [$.definition, $.module_pattern_field, $._any_ident],
    [$.definition, $.module_pattern_field],
    [$.definition, $._pattern],
    [$.definition, $._atom_pattern],
    [$.type_definition, $.quick_enum_definition, $.constructor_head, $.qualified_upper],
    [$.constructor_head, $.qualified_upper],
    [$._primary, $.constructor_head],
    [$._primary, $.constructor_head, $.qualified_upper],
    [$.type_definition, $.quick_enum_definition, $.constructor_head, $.qualified_upper, $._primary],
    [$._primary, $.qualified_upper, $._any_ident],
    [$.type_definition, $.quick_enum_definition, $.constructor_head, $.qualified_upper, $._any_ident],
  ],

  rules: {
    source_file: ($) => layoutSep($._item, $._sep),

    _sep: ($) => choice(";", $._auto_semi),

    // ---- Comments & Attributes -----------------------------------------------

    doc_comment: (_) => token(seq("///", /[^\n]*/)),
    line_comment: (_) => token(seq("//", optional(seq(/[^/\n]/, /[^\n]*/)))),

    module_attribute: ($) =>
      seq(
        "@module",
        ".",
        field("path", $.attr_path),
        "=",
        field("value", $._expr)
      ),

    attribute: ($) =>
      choice(
        $.doc_comment,
        prec.right(
          seq(
            "@",
            field("path", $.attr_path),
            optional(seq("=", field("value", $._expr), optional($._auto_semi)))
          )
        ),
        // `@expect_type = Int -> String`: the only attribute whose value is a type.
        prec.right(
          seq(
            "@",
            field("path", alias($.expect_type, $.attr_path)),
            // The end of the line is required: `Foo Int Int -> …` would otherwise also
            // read as the type `Foo Int` and a definition that starts with `Int`.
            optional(seq("=", field("type", $._type), $._sep))
          )
        )
      ),

    expect_type: (_) => "expect_type",

    attr_path: ($) =>
      prec.left(seq($._attr_ident, repeat(seq(".", $._attr_ident)))),

    _attr_ident: ($) =>
      choice($.identifier, $.upper_identifier, "implicit", "in", "of", "as", "is", "todo"),

    // ---- Items ---------------------------------------------------------------

    _item: ($) =>
      seq(
        repeat($.attribute),
        choice(
          $.module_attribute,
          $.use_statement,
          $.module_definition,
          $.type_definition,
          $.quick_enum_definition,
          $.constructor_head,
          $.declaration,
          $.definition,
          $.implicit_definition,
          $.implicit_statement
        )
      ),

    use_statement: ($) =>
      prec.right(
        seq(
          "use",
          optional("implicit"),
          field("target", choice($.string, $.module_path)),
          optional(
            choice(
              seq(".*", optional(seq("except", "{", commaSep($._any_ident), "}"))),
              seq("as", field("alias", $._any_ident)),
              seq("{", commaSep($.use_pick), "}")
            )
          ),
          optional(seq("except", "implicit"))
        )
      ),

    use_pick: ($) =>
      choice(
        alias("self", $.self_keyword),
        seq(field("name", $._any_ident), optional(seq("as", field("alias", $._any_ident))))
      ),

    module_definition: ($) =>
      seq(
        alias("module", $.module_keyword),
        choice(
          seq(":=", field("value", $._expr)),
          seq(":", field("type", $._type), "=", field("value", $._expr)),
          seq(":>", field("signature", $._type), "=", field("value", $._expr))
        )
      ),

    type_definition: ($) =>
      seq(
        field("name", $.upper_identifier),
        repeat($.type_param),
        "::",
        field("body", $._type),
        optional($.deriving)
      ),

    // `deriving Eq, Ord` after a type.
    deriving: ($) => seq("deriving", $._type, repeat(seq(",", $._type))),

    quick_enum_definition: ($) =>
      seq(
        field("name", $.upper_identifier),
        repeat($.type_param),
        "::=",
        optional("|"),
        $.constructor_variant,
        repeat(seq("|", $.constructor_variant)),
        optional($.deriving)
      ),

    type_param: ($) =>
      choice(
        $.upper_identifier,
        seq("(", $.upper_identifier, ":", $._type, ")")
      ),

    constructor_head: ($) =>
      prec.right(
        seq(
          field("name", $.upper_identifier),
          repeat($.constructor_param)
        )
      ),

    constructor_variant: ($) =>
      prec.right(
        seq(field("name", $.upper_identifier), repeat($.constructor_param))
      ),

    constructor_param: ($) =>
      choice(
        seq("(", field("name", $.identifier), ":", field("type", $._type), ")"),
        $._type_atom
      ),

    declaration: ($) =>
      seq(
        field("name", $._any_ident),
        ":",
        field("type", $._type)
      ),

    definition: ($) =>
      choice(
        seq(
          field("name", choice($.identifier, $.operator_ref)),
          choice(
            seq(":", field("type", $._type), choice("=", ":="), field("body", $._expr)),
            seq(
              optional(field("implicits", $.implicit_params)),
              repeat(field("param", $._atom_pattern)),
              optional(seq(choice("->", ":>"), field("return_type", $._type))),
              choice(":=", "="),
              field("body", $._expr)
            )
          )
        ),
        seq(
          field("pattern", choice($.tuple_pattern, $.list_pattern, $.module_pattern, $.hole, $.constructor_pattern, $.unit, $.as_pattern)),
          optional(seq(":", field("type", $._type))),
          choice(":=", "="),
          field("body", $._expr)
        )
      ),

    implicit_definition: ($) =>
      seq(
        "implicit",
        optional(seq($.implicit_params, "->")),
        field("type", $._type),
        "=",
        field("body", $._expr)
      ),

    implicit_statement: ($) =>
      seq("implicit", field("expr", $._expr)),

    implicit_params: ($) =>
      seq(
        alias($._dot_lbrace, ".{"),
        layoutSep($.signature_member, $._sep),
        alias($._rbrace, "}")
      ),

    // ---- Expressions ---------------------------------------------------------

    _expr: ($) =>
      choice(
        $.lambda_expression,
        $.case_expression,
        $.with_expression,
        $.if_expression,
        $.for_expression,
        $.binary_expression,
        $.range_expression,
        $.is_expression,
        $.postfix_expression,
        $.unary_expression,
        $.call_expression,
        $.import_expression,
        $.todo_expression,
        $._primary
      ),

    lambda_expression: ($) =>
      prec.right(
        PREC.CONTROL,
        seq(
          "\\",
          choice(
            repeat1(alias($._piped_branch, $.branch)),
            seq(
              optional(field("implicits", $.implicit_params)),
              repeat(field("param", $._atom_pattern)),
              optional(seq("->", field("return_type", $._type))),
              "=>",
              field("body", $._expr)
            )
          )
        )
      ),

    case_expression: ($) =>
      prec.right(
        PREC.CONTROL,
        seq("case", field("scrutinee", $._expr), "of", $.branch, repeat(alias($._piped_branch, $.branch)))
      ),

    with_expression: ($) =>
      prec.right(
        PREC.CONTROL,
        seq(field("scrutinee", $._expr), "with", $.branch, repeat(alias($._piped_branch, $.branch)))
      ),

    _piped_branch: ($) =>
      prec.right(
        PREC.CONTROL,
        seq(
          "|",
          field("pattern", $._pattern),
          optional(seq("as", field("as_name", $.identifier))),
          optional(seq("if", field("guard", $._expr))),
          "=>",
          field("body", $._expr)
        )
      ),

    branch: ($) =>
      prec.right(
        PREC.CONTROL,
        seq(
          optional("|"),
          field("pattern", $._pattern),
          optional(seq("as", field("as_name", $.identifier))),
          optional(seq("if", field("guard", $._expr))),
          "=>",
          field("body", $._expr)
        )
      ),

    if_expression: ($) =>
      prec.right(
        PREC.CONTROL,
        seq(
          "if",
          field("condition", $._expr),
          "then",
          field("consequence", $._expr),
          optional(seq("else", field("alternative", $._expr)))
        )
      ),

    for_expression: ($) =>
      prec.right(
        PREC.CONTROL,
        seq(
          "for",
          field("pattern", $._pattern),
          "in",
          field("source", $._expr),
          "=>",
          field("body", $._expr)
        )
      ),

    binary_expression: ($) => {
      /** @type {[number, string, "left" | "right"][]} */
      const table = [
        [PREC.COALESCE, "??", "right"],
        [PREC.PIPE, "|>", "left"],
        [PREC.PIPE, ">>", "left"],
        [PREC.PIPE, "<|", "right"],
        [PREC.PIPE, "<<", "right"],
        [PREC.OR, "or", "left"],
        [PREC.AND, "and", "left"],
        [PREC.CMP, "==", "left"],
        [PREC.CMP, "!=", "left"],
        [PREC.CMP, "<", "left"],
        [PREC.CMP, "<=", "left"],
        [PREC.CMP, ">", "left"],
        [PREC.CMP, ">=", "left"],
        [PREC.ADD, "+", "left"],
        [PREC.ADD, "-", "left"],
        [PREC.ADD, "<>", "left"],
        [PREC.MUL, "*", "left"],
        [PREC.MUL, "/", "left"],
        [PREC.MUL, "%", "left"],
      ];
      return choice(
        ...table.map(([p, op, assoc]) =>
          (assoc === "left" ? prec.left : prec.right)(
            p,
            seq(field("left", $._expr), field("operator", op), field("right", $._expr))
          )
        )
      );
    },

    range_expression: ($) =>
      prec.left(
        PREC.RANGE,
        seq(field("start", $._expr), choice("..=", "..<"), field("end", $._expr))
      ),

    is_expression: ($) =>
      prec.left(
        PREC.CMP,
        seq(field("value", $._expr), "is", field("target", choice($._pattern, $._type)))
      ),

    postfix_expression: ($) =>
      prec.left(
        PREC.POSTFIX,
        seq(field("expr", $._expr), field("operator", choice("?", "?!", "!!")))
      ),

    unary_expression: ($) =>
      prec.right(
        PREC.UNARY,
        seq(field("operator", choice("-", "not")), field("operand", $._expr))
      ),

    import_expression: ($) => seq("import", field("path", $.string)),

    todo_expression: ($) =>
      prec.right(PREC.APP, seq("todo", optional(field("message", $.string)))),

    call_expression: ($) =>
      prec.right(
        PREC.APP,
        seq(field("function", $._primary), repeat1(field("argument", $._primary)))
      ),

    _primary: ($) =>
      choice(
        $.field_expression,
        $.meta_expression,
        $.implicit_application,
        $.identifier,
        $.upper_identifier,
        $.integer,
        $.float,
        $.string,
        $.atom,
        $.hole,
        $.unit,
        $.operator_ref,
        $.ascription_expression,
        $.parenthesized_expression,
        $.tuple_expression,
        $.block_expression,
        $.list_expression,
        $.module_expression
      ),

    field_expression: ($) =>
      prec.left(PREC.PRIMARY, seq(field("target", $._primary), ".", field("field", $._any_ident))),

    meta_expression: ($) =>
      prec.left(PREC.PRIMARY, seq(field("target", $._primary), ".@", field("path", $.attr_path))),

    implicit_application: ($) =>
      prec.left(
        PREC.PRIMARY,
        seq(
          field("target", $._primary),
          alias($._dot_lbrace, ".{"),
          layoutSep($.implicit_arg, choice(",", $._sep)),
          alias($._rbrace, "}")
        )
      ),

    implicit_arg: ($) =>
      choice(
        seq("=", $.module_path),
        seq(field("name", $._any_ident), "=", field("value", $._expr)),
        $._expr
      ),

    ascription_expression: ($) =>
      seq("(", field("expr", $._expr), choice(":", ":>"), field("type", $._type), ")"),

    parenthesized_expression: ($) => seq("(", $._expr, ")"),

    tuple_expression: ($) =>
      seq("(", $._expr, ",", optional(seq($._expr, repeat(seq(",", $._expr)), optional(","))), ")"),

    block_expression: ($) =>
      seq(
        "(",
        choice(
          seq($.block_statement, repeat1(seq(";", $.block_statement)), optional(";")),
          seq($.block_statement, ";")
        ),
        ")"
      ),

    block_statement: ($) => choice($._item, $._expr),

    list_expression: ($) =>
      seq(
        "[",
        optional(
          seq(
            $._list_elem,
            repeat(seq(",", $._list_elem)),
            optional(",")
          )
        ),
        "]"
      ),

    _list_elem: ($) => choice(seq("..", $._expr), $._expr),

    module_expression: ($) =>
      seq(
        alias($._lbrace, "{"),
        layoutSep($.module_member, $._sep),
        alias($._rbrace, "}")
      ),

    module_member: ($) =>
      choice(
        seq("..", field("spread", $._expr)),
        seq("=", field("pun", $.module_path)),
        $._item
      ),

    // ---- Patterns ------------------------------------------------------------

    _pattern: ($) => choice($.or_pattern, $.as_pattern, $.constructor_pattern, $.range_pattern, $._atom_pattern),

    or_pattern: ($) =>
      prec.left(1, seq($._pattern, "|", $._pattern)),

    as_pattern: ($) =>
      prec.left(2, seq($._pattern, "as", field("name", $.identifier))),

    constructor_pattern: ($) =>
      prec.right(
        3,
        seq(
          field("constructor", $.qualified_upper),
          repeat1($._atom_pattern)
        )
      ),

    range_pattern: ($) =>
      seq(
        choice($.integer, seq("-", $.integer), $.module_path),
        choice("..=", "..<"),
        choice($.integer, seq("-", $.integer), $.module_path)
      ),

    _atom_pattern: ($) =>
      choice(
        $.hole,
        $.identifier,
        alias($.qualified_upper, $.constructor_path),
        $.integer,
        $.float,
        $.string,
        $.atom,
        $.unit,
        $.typed_pattern,
        $.tuple_pattern,
        $.parenthesized_pattern,
        $.list_pattern,
        $.module_pattern
      ),

    typed_pattern: ($) =>
      seq("(", field("pattern", $._pattern), ":", field("type", $._type), ")"),

    parenthesized_pattern: ($) => seq("(", $._pattern, ")"),

    tuple_pattern: ($) =>
      seq("(", $._pattern, ",", optional(seq($._pattern, repeat(seq(",", $._pattern)), optional(","))), ")"),

    list_pattern: ($) =>
      seq(
        "[",
        optional(
          seq(
            $._list_pat_elem,
            repeat(seq(",", $._list_pat_elem)),
            optional(",")
          )
        ),
        "]"
      ),

    _list_pat_elem: ($) => choice(seq("..", $._pattern), $._pattern),

    module_pattern: ($) =>
      seq(
        alias($._lbrace, "{"),
        layoutSep($.module_pattern_field, $._sep),
        alias($._rbrace, "}")
      ),

    module_pattern_field: ($) =>
      seq(
        field("name", $.identifier),
        optional(seq(choice(":", "?:"), field("type", $._type))),
        optional(seq(choice("=", ":="), field("default", $._expr)))
      ),

    // ---- Types ---------------------------------------------------------------

    _type: ($) =>
      choice(
        $.function_type,
        $.union_type,
        $.intersection_type,
        $.difference_type,
        $.tuple_type,
        $.type_named,
        // A negative number is one literal: `LOW :: -5`.
        $.negative_type,
        $._type_atom
      ),

    negative_type: ($) => seq("-", choice($.integer, $.float)),

    function_type: ($) =>
      prec.right(
        PREC.TYPE_FN,
        choice(
          seq($.implicit_params, "->", $._type),
          seq("(", $._type, ",", $._type, repeat(seq(",", $._type)), ")", "->", $._type),
          seq($._type, "->", $._type)
        )
      ),

    union_type: ($) =>
      prec.left(
        PREC.TYPE_UNION,
        choice(
          seq("|", $._type, repeat(seq("|", $._type))),
          seq($._type, "|", $._type)
        )
      ),

    intersection_type: ($) =>
      prec.left(PREC.TYPE_INTER, seq($._type, "&", $._type)),

    difference_type: ($) =>
      prec.left(PREC.TYPE_DIFF, seq($._type, "\\", $._type)),

    tuple_type: ($) =>
      prec.left(PREC.TYPE_TUPLE, seq($._type, "*", $._type)),

    type_named: ($) =>
      prec.right(
        PREC.TYPE_APP,
        seq(
          choice($.qualified_upper, $.type_variable),
          repeat1($._type_atom)
        )
      ),

    _type_atom: ($) =>
      choice(
        $.qualified_upper,
        $.type_variable,
        $.atom,
        $.integer,
        $.float,
        $.string,
        $.unit,
        $.parenthesized_type,
        $.signature_type
      ),

    parenthesized_type: ($) => seq("(", $._type, ")"),

    signature_type: ($) =>
      seq(
        alias($._lbrace, "{"),
        layoutSep($.signature_member, $._sep),
        alias($._rbrace, "}")
      ),

    signature_member: ($) =>
      seq(
        repeat($.attribute),
        field("name", $._any_ident),
        choice(
          seq(repeat($.type_param), "::", field("type", $._type)),
          seq(choice(":", "?:"), field("type", $._type))
        )
      ),

    // ---- Tokens & Primitives -------------------------------------------------

    module_path: ($) =>
      prec.left(seq($._any_ident, repeat(seq(".", $._any_ident)))),

    qualified_upper: ($) =>
      choice(
        $.upper_identifier,
        seq($._any_ident, repeat(seq(".", $._any_ident)), ".", $.upper_identifier)
      ),

    _any_ident: ($) => choice($.identifier, $.upper_identifier),

    identifier: (_) => /[a-z_][a-zA-Z0-9_]*/,
    upper_identifier: (_) => /[A-Z][a-zA-Z0-9_]*/,
    type_variable: (_) => /'[A-Z][a-zA-Z0-9_]*/,
    atom: (_) => /\$[a-zA-Z_][a-zA-Z0-9_]*/,
    hole: (_) => "_",
    unit: (_) => seq("(", ")"),

    operator_ref: (_) =>
      seq(
        "(",
        choice(
          "+", "-", "*", "/", "%", "<>",
          "==", "!=", "<", "<=", ">", ">=",
          "|>", "<|", ">>", "<<", "??"
        ),
        ")"
      ),

    integer: (_) =>
      token(
        choice(
          /0[xX][0-9a-fA-F_]+/,
          /0[bB][01_]+/,
          /0[oO][0-7_]+/,
          /[0-9][0-9_]*/
        )
      ),

    float: (_) =>
      token(
        choice(
          /[0-9][0-9_]*\.[0-9][0-9_]*([eE][+-]?[0-9][0-9_]*)?/,
          /[0-9][0-9_]*[eE][+-]?[0-9][0-9_]*/
        )
      ),

    string: ($) =>
      seq(
        '"',
        repeat(
          choice(
            $.string_content,
            $.escape_sequence,
            $.string_interpolation
          )
        ),
        '"'
      ),

    string_content: (_) => token.immediate(prec(1, /([^"\\$]|(\$[^(]))+/)),
    escape_sequence: (_) => token.immediate(/\\[ntr\\"$]/),
    string_interpolation: ($) => seq(token.immediate("$("), $._expr, ")"),
  },
});

function commaSep(rule) {
  return optional(seq(rule, repeat(seq(",", rule)), optional(",")));
}

function layoutSep(rule, separator) {
  return optional(seq(rule, repeat(seq(separator, rule)), optional(separator)));
}
