# 6. Reference

A compact index of Core v0's surface syntax. The chapters remain the source of truth; this page is for looking things up.

## Keywords

| Keyword | Use |
|---|---|
| `case` … `of` | Total pattern matching ([§4](./04-patterns-and-errors.md#total-matching-case--of)) |
| `with` | Partial pattern matching ([§4](./04-patterns-and-errors.md#partial-matching-expr-with)) |
| `if` `then` `else` | Conditionals; also `if` as a pattern guard |
| `for` `in` | Iteration ([§1](./01-syntax-and-basics.md#iteration-for)) |
| `use`, `import`, `except` | Bringing modules into scope ([§2](./02-types-and-modules.md#import-and-use)) |
| `implicit` | Activating an implicit; `use implicit`, `except implicit` |
| `as` | Renaming in `use`; whole-value binding in patterns |
| `and` `or` `not` | Boolean operators (short-circuiting) |

Reserved for Phase 2: `todo`.

## Operators and Punctuation

| Token | Meaning |
|---|---|
| `::` | Compile-time definition (types, signatures, type functions, constants) |
| `:=` | Inferred runtime definition |
| `=` | Checked runtime definition; metadata and named implicit arguments |
| `:` | Type annotation, declaration, transparent ascription |
| `:>` | Opaque sealing |
| `->` | Function type; result annotation |
| `=>` | Lambda body, match branch, `for` body |
| `\` | Lambda (in expressions); type difference (in types) |
| `\|` | Union (in types); branch and or-pattern separator (in matches) |
| `&` | Intersection of types and signatures |
| `*` | Tuple type (in types); multiplication (in expressions) |
| `$name` | Atom; tag when in head position |
| `'Name` | Generic type variable |
| `_` | Wildcard pattern, discard binding, anonymous implicit, partial-application hole |
| `..` | Module spread `{ ..m }`; list rest `[x, ..xs]` |
| `..=` `..<` | Inclusive and exclusive integer ranges (`0..=9`, `0..<n`) |
| `.` | Field projection |
| `.{ … }` | Implicit parameters (definitions) and explicit implicit arguments (calls) |
| `@name` | Metadata attribute |
| `.@name` | Metadata read (`x.@source`) |
| `?` `?!` `!!` | Postfix block-propagate, function-propagate, panic-unwrap |
| `??` | Fallback unwrap |
| `\|>` `<\|` | Pipes |
| `>>` `<<` | Composition |
| `+` `-` `*` `/` `%` | Arithmetic (overloadable, [§3](./03-implicits.md#operator-signatures)) |
| `<>` | Concatenation (overloadable) |
| `==` `!=` `<` `<=` `>` `>=` | Comparison (overloadable through `Eq` / `Ord`) |
| `;` | Statement separator in blocks; member separator in modules |
| `,` | Tuple, list, and parameter-list separator |
| `//` `/* */` `///` | Line comment, nestable block comment, doc comment |

## Precedence and Associativity

| Level | Forms | Associativity |
|---|---|---|
| 1 | names, literals, `(e)`, `{…}`, `[…]`, `m.field`, `f.{M}`, `x.@meta` | — |
| 2 | application `f a b`, tag construction `$some x` | — |
| 3 | prefix `-x`, `not x` | — |
| 4 | `*` `/` `%` | left |
| 5 | `+` `-` `<>` | left |
| 6 | `..=` `..<` | none |
| 7 | `==` `!=` `<` `<=` `>` `>=` | none |
| 8 | `and` | left |
| 9 | `or` | left |
| 10 | `\|>` `>>` (left), `<\|` `<<` (right), no mixing | — |
| 11 | postfix `?` `?!` `!!` | postfix |
| 12 | `??` | right |
| 13 | `with`, `case … of`, `if … then … else`, `\ … =>`, `for … =>` | extend right |
| 14 | `::` `:=` `=` | — |

Ascription `(e : T)` and sealing `(e :> S)` are only written inside parentheses. Level-13 forms may be the right operand of any binary operator without parentheses (`println <| case x of …`).

## Grammar Sketch

Informal EBNF: `{ x }` repeats, `[ x ]` is optional. It shows the shape of the language and is not normative; layout rules ([§1](./01-syntax-and-basics.md#blocks-and-parentheses)) and precedence (above) refine it.

```text
file        = { module_attr | use_stmt | item } ;
module_attr = "@module." path "=" expr ;
item        = { attribute } ( type_def | declaration | definition | implicit_stmt ) ;
attribute   = "@" path [ "=" expr ] | "///" text ;

type_def    = Name { param } "::" type ;
declaration = name ":" type ;                                    (* type without body *)
definition  = pattern def_op expr
            | name [ implicits ] { param } [ result ] def_op expr ;
def_op      = ":=" | "=" | ":" type "=" | ":>" type "=" ;
result      = "->" type | ":>" type ;
implicits   = ".{" sig_member { sep sig_member } "}" ;

use_stmt    = "use" [ "implicit" ] use_target [ "as" name ]
              [ "{" use_item { "," use_item } "}" ] [ "except" ( "implicit" | "{" names "}" ) ] ;
implicit_stmt = "implicit" expr ;

expr        = lambda | match | conditional | loop | operator_expr ;
lambda      = "\" ( { param } [ "->" type ] "=>" expr | branches ) ;
match       = "case" expr "of" branches | operator_expr "with" branches ;
branches    = [ "|" ] branch { "|" branch } ;
branch      = pattern { "|" pattern } [ "as" name ] [ "if" expr ] "=>" expr ;
conditional = "if" expr "then" expr [ "else" expr ] ;
loop        = "for" pattern "in" expr "=>" expr ;
operator_expr = application { operator application } [ postfix ] ;
application = primary { primary } | atom primary ;
primary     = name | literal | atom | "(" ")" | "(" expr ")" | tuple | block
            | module | list | primary "." name | primary ".{" args "}" | primary ".@" path ;
block       = "(" statement { ";" statement } [ ";" ] ")" ;              (* contains ";" or a binding *)
module      = "{" [ member { sep member } ] "}" ;
list        = "[" [ expr { "," expr } [ "," ".." expr ] [ "," ] ] "]" ;

type        = type_term { ( "|" | "&" | "\" | "*" ) type_term } | type "->" type
            | "(" type { "," type } ")" "->" type | implicits "->" type ;
type_term   = Name { type_arg } | "'" Name { type_arg } | atom [ type_arg ]
            | literal | "{" [ sig_member { sep sig_member } ] "}" | "(" type ")" ;
sig_member  = name ":" type | Name "::" type ;
sep         = ";" | newline ;
```

## Conventions

- **Naming:** see the [naming table](./README.md#naming-conventions).
- **Data-first arguments:** the value being operated on comes first (`map xs f`), so pipelines read left to right.
- **Definitions:** LHS style for named functions and producers; `\` lambdas for anonymous callbacks; `main ()` for the entry point.
- **Postfix operators** are written with a space before them: `read path ?`.
- **Errors:** prefer `Fallible T E` for value-producing operations, `Status E` for effect-only operations, and `Result T E` when `T` may itself contain errors.
