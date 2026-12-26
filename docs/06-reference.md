# 6. Reference

A compact index of Core v0's surface syntax. The chapters remain the source of truth; this page is for looking things up.

## Keywords

| Keyword | Use |
|---|---|
| `case` … `of` | Total pattern matching ([§4](./04-patterns-and-errors.md#total-matching-case--of)) |
| `with` | Partial pattern matching ([§4](./04-patterns-and-errors.md#partial-matching-expr-with)) |
| `if` `then` `else` | Conditionals; also `if` as a pattern guard ([§4](./04-patterns-and-errors.md#conditionals-if-and-pattern-testing-is)) |
| `is` | Pattern and runtime type test / narrowing ([§4](./04-patterns-and-errors.md#pattern-and-type-testing-expr-is-target)) |
| `for` `in` | Iteration over `Sequence` ([§1](./01-syntax-and-basics.md#iteration-for)) |
| `use`, `import`, `except` | Bringing modules into scope ([§2](./02-types-and-modules.md#import-and-use)) |
| `implicit` | Anonymous implicit definition (`implicit T = …`), or activating an implicit (`implicit expr`, `use implicit`, `except implicit`) |
| `deriving` | Instances built from the parts of a type ([§3](./03-implicits.md#derivation)) |
| `as` | Renaming in `use`; whole-value binding in patterns |
| `and` `or` `not` | Boolean operators (short-circuiting) |
| `todo` | Typed development hole (`todo`, `todo "…"`) ([§1](./01-syntax-and-basics.md#typed-holes-todo)) |

Contextual words (not reserved elsewhere): `self` inside `use … { … }` pick lists ([§2](./02-types-and-modules.md#import-and-use)), and `module` as a file-level definition target (`module :> S = …`, [§2](./02-types-and-modules.md#sealing-and-defining-a-file-module)).

## Operators and Punctuation

| Token | Meaning |
|---|---|
| `::` | Compile-time definition (types, signatures, type functions, constants) |
| `::=` | Quick-enum definition (binds type name and all constructors on its right) |
| `:=` | Inferred runtime definition |
| `=` | Checked runtime definition; metadata, field punning (`=name`), and named implicit arguments |
| `:` | Type annotation, declaration, transparent ascription |
| `?:` | Optional signature field (`port?: Int`) or optional module-pattern binding |
| `:>` | Opaque sealing |
| `->` | Function type; result annotation |
| `=>` | Lambda body, match branch, `for` body |
| `\` | Lambda (in expressions); type difference (in types) |
| `\|` | Union (in types); branch and or-pattern separator (in matches and `is`) |
| `&` | Intersection of types and signatures |
| `*` | Tuple type (in types); multiplication (in expressions) |
| `$name` | Payload-free global atom (singleton type) |
| `'Name` | Generic type variable |
| `_` | Wildcard pattern, discard binding, partial-application hole |
| `..` | Module spread `{ ..m }` (static projection); list rest `[x, ..xs]` |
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
| `;` | Statement separator in blocks; member separator in modules and module patterns |
| `,` | Tuple, list, and parameter-list separator |
| `//` `/* */` `///` | Line comment, nestable block comment, doc comment |

## Precedence and Associativity

| Level | Forms | Associativity |
|---|---|---|
| 1 | names, literals, `$atom`, `todo`, `(e)`, `{…}`, `[…]`, `m.field`, `f.{M}`, `x.@meta` | — |
| 2 | application `f a b`, constructor calls `Some x`, `Rect 2.0 3.0`, `todo "…"` | — |
| 3 | prefix `-x`, `not x` | — |
| 4 | `*` `/` `%` | left |
| 5 | `+` `-` `<>` | left |
| 6 | `..=` `..<` | none |
| 7 | `==` `!=` `<` `<=` `>` `>=` `is` | none |
| 8 | `and` | left |
| 9 | `or` | left |
| 10 | `\|>` `>>` (left), `<\|` `<<` (right), no mixing | — |
| 11 | postfix `?` `?!` `!!` | postfix |
| 12 | `??` | right |
| 13 | `with`, `case … of`, `if … then … else`, `\ … =>`, `for … =>` | extend right |
| 14 | `::` `::=` `:=` `=` | — |

Ascription `(e : T)` and sealing `(e :> S)` are only written inside parentheses. Level-13 forms may be the right operand of any binary operator without parentheses (`println <| case x of …`).

## Grammar Sketch

Informal EBNF: `{ x }` repeats, `[ x ]` is optional. It shows the shape of the language and is not normative; layout rules ([§1](./01-syntax-and-basics.md#blocks-and-parentheses)) and precedence (above) refine it.

```text
file          = { module_attr | use_stmt | module_def | item } ;
module_attr   = "@module." path "=" expr ;
module_def    = "module" ( ":=" | ":" type "=" | ":>" type "=" ) expr ;
item          = { attribute } ( type_def | quick_enum | ctor_head
                              | declaration | definition | implicit_def | implicit_stmt ) ;
attribute     = "@" path [ "=" expr ] | "@expect_type" "=" type | "///" text ;

type_def      = Name { param } "::" type [ deriving ] ;
quick_enum    = Name { param } "::=" [ "|" ] ctor_alt { "|" ctor_alt } [ deriving ] ;
ctor_alt      = Name { ctor_param } ;
ctor_head     = Name { ctor_param } [ deriving ] ;
deriving      = "deriving" type_name { "," type_name } ;   (* Eq, std.json.Json *)
ctor_param    = type_term | "(" name ":" type ")" | name ;

declaration   = name ":" type ;                                  (* type without body *)
definition    = pattern def_op expr
              | name [ implicits ] { param } [ result ] def_op expr ;
def_op        = ":=" | "=" | ":" type "=" | ":>" type "=" ;
result        = "->" type | ":>" type ;
implicits     = ".{" sig_member { sep sig_member } "}" ;

use_stmt      = "use" [ "implicit" ] use_target
                ( ".*" [ "except" "{" names "}" ]
                | [ "as" name ]
                | "{" use_item { "," use_item } "}" )
                [ "except" "implicit" ] ;
use_item      = "self" | name [ "as" name ] ;
implicit_def  = "implicit" [ implicits "->" ] type "=" expr ;
implicit_stmt = "implicit" expr ;

expr          = lambda | match | conditional | loop | operator_expr ;
lambda        = "\" ( { param } [ "->" type ] "=>" expr | branches ) ;
match         = "case" expr "of" branches | operator_expr "with" branches ;
branches      = [ "|" ] branch { "|" branch } ;
branch        = pattern { "|" pattern } [ "as" name ] [ "if" expr ] "=>" expr ;
conditional   = "if" expr "then" expr [ "else" expr ] ;
loop          = "for" pattern "in" expr "=>" expr ;
operator_expr = application { operator application } [ "is" is_target ] [ postfix ] ;
is_target     = pattern { "|" pattern } | type ;
application   = primary { primary } | "todo" string ;
primary       = name | Name | literal | atom | "todo" | "(" ")" | "(" expr ")"
              | tuple | block | module | list
              | primary "." name | primary ".{" args "}" | primary ".@" path ;
block         = "(" statement { ";" statement } [ ";" ] ")" ;    (* contains ";" or a binding *)
module        = "{" [ member { sep member } ] "}" ;
member        = ".." expr | "=" path | item ;
list          = "[" [ expr { "," expr } [ "," ".." expr ] [ "," ] ] "]" ;

type          = type_term { ( "|" | "&" | "\" | "*" ) type_term } | type "->" type
              | "(" type { "," type } ")" "->" type | implicits "->" type ;
type_term     = Name { type_arg } | "'" Name { type_arg } | atom
              | literal | "{" [ sig_member { sep sig_member } ] "}" | "(" type ")" ;
sig_member    = name ( ":" | "?:" ) type | Name { param } "::" type ;
sep           = ";" | newline ;
```

## Conventions

- **Naming:** see the [naming table](./README.md#naming-conventions).
- **Data-first arguments:** the value being operated on comes first (`map xs f`), so pipelines read left to right.
- **Definitions:** LHS style for named functions and producers; `\` lambdas for anonymous callbacks; `main ()` for the entry point.
- **Constructors vs. atoms:** declare constructors (`PascalCase`) for structured data and values you match on across a codebase; use atoms (`$camelCase`) for flags, open vocabularies, channel labels, and one-off simple errors.
- **Postfix operators** are written with a space before them: `read path ?`.
- **Errors:** prefer `Fallible T E` for value-producing operations, `Status E` (`Fallible () E`) for effect-only operations, and `Result T E` when `T` may itself contain errors. Use `filter_map` to narrow lists.
- **Higher-order purity:** ordinary function types `A -> B` allow captured effects; use `Pure (A -> B)` when a callee requires a function that carries no effects, and `Pure T` for data that carries none ([§3](./03-implicits.md#higher-order-purity-pure)).
