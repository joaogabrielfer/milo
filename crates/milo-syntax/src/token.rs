use crate::span::Span;
use std::fmt;

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // Keywords
    Case,
    Of,
    With,
    If,
    Then,
    Else,
    Is,
    For,
    In,
    Use,
    Import,
    Implicit,
    Deriving,
    Except,
    As,
    And,
    Or,
    Not,
    Todo,

    // Names & literals
    Ident(String),       // snake_case / lowercase identifier
    UpperIdent(String),  // PascalCase / SCREAMING_SNAKE_CASE
    TypeVar(String),     // 'T (stored without leading `'`)
    Atom(String),        // $timeout (stored without leading `$`)
    Int(i64),
    Float(f64),
    String(String),      // plain string without interpolation
    StrStart(String),    // "hello $(
    StrMid(String),      // ) middle $(
    StrEnd(String),      // ) end"
    DocComment(String),  // /// ...

    // Definition & type operators
    ColonColonEq, // ::=
    ColonColon,   // ::
    ColonEq,      // :=
    Eq,           // =
    QuestionColon,// ?:
    ColonGt,      // :>
    Colon,        // :
    Arrow,        // ->
    FatArrow,     // =>
    Backslash,    // \
    Pipe,         // |
    Amp,          // &
    Underscore,   // _

    // Ranges, spreads, projection, implicits, metadata
    DotDotEq, // ..=
    DotDotLt, // ..<
    DotDot,   // ..
    DotLBrace,// .{
    DotAt,    // .@
    Dot,      // .
    At,       // @

    // Error propagation & unwrap
    QuestionBang, // ?!
    BangBang,     // !!
    QuestionQuestion, // ??
    Question,     // ?

    // Pipes & composition
    PipeGt, // |>
    LtPipe, // <|
    GtGt,   // >>
    LtLt,   // <<

    // Arithmetic & concatenation
    Plus,    // +
    Minus,   // -
    Star,    // *
    Slash,   // /
    Percent, // %
    Concat,  // <>

    // Comparison
    EqEq,   // ==
    BangEq, // !=
    LtEq,   // <=
    Lt,     // <
    GtEq,   // >=
    Gt,     // >

    // Delimiters & separators
    Semi,     // ;
    Comma,    // ,
    LParen,   // (
    RParen,   // )
    LBrace,   // {
    RBrace,   // }
    LBracket, // [
    RBracket, // ]

    Eof,
}

impl fmt::Display for TokenKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TokenKind::Case => write!(f, "`case`"),
            TokenKind::Of => write!(f, "`of`"),
            TokenKind::With => write!(f, "`with`"),
            TokenKind::If => write!(f, "`if`"),
            TokenKind::Then => write!(f, "`then`"),
            TokenKind::Else => write!(f, "`else`"),
            TokenKind::Is => write!(f, "`is`"),
            TokenKind::For => write!(f, "`for`"),
            TokenKind::In => write!(f, "`in`"),
            TokenKind::Use => write!(f, "`use`"),
            TokenKind::Import => write!(f, "`import`"),
            TokenKind::Implicit => write!(f, "`implicit`"),
            TokenKind::Deriving => write!(f, "`deriving`"),
            TokenKind::Except => write!(f, "`except`"),
            TokenKind::As => write!(f, "`as`"),
            TokenKind::And => write!(f, "`and`"),
            TokenKind::Or => write!(f, "`or`"),
            TokenKind::Not => write!(f, "`not`"),
            TokenKind::Todo => write!(f, "`todo`"),
            TokenKind::Ident(s) => write!(f, "identifier `{s}`"),
            TokenKind::UpperIdent(s) => write!(f, "name `{s}`"),
            TokenKind::TypeVar(s) => write!(f, "type variable `'{s}`"),
            TokenKind::Atom(s) => write!(f, "atom `${s}`"),
            // Its digits, without a sign.
            TokenKind::Int(n) => write!(f, "integer `{}`", n.unsigned_abs()),
            TokenKind::Float(x) => write!(f, "float `{x}`"),
            TokenKind::String(_) => write!(f, "string literal"),
            TokenKind::StrStart(_) => write!(f, "interpolated string"),
            TokenKind::StrMid(_) => write!(f, "string interpolation continuation"),
            TokenKind::StrEnd(_) => write!(f, "end of interpolated string"),
            TokenKind::DocComment(_) => write!(f, "doc comment"),
            TokenKind::ColonColonEq => write!(f, "`::=`"),
            TokenKind::ColonColon => write!(f, "`::`"),
            TokenKind::ColonEq => write!(f, "`:=`"),
            TokenKind::Eq => write!(f, "`=`"),
            TokenKind::QuestionColon => write!(f, "`?:`"),
            TokenKind::ColonGt => write!(f, "`:>`"),
            TokenKind::Colon => write!(f, "`:`"),
            TokenKind::Arrow => write!(f, "`->`"),
            TokenKind::FatArrow => write!(f, "`=>`"),
            TokenKind::Backslash => write!(f, "`\\`"),
            TokenKind::Pipe => write!(f, "`|`"),
            TokenKind::Amp => write!(f, "`&`"),
            TokenKind::Underscore => write!(f, "`_`"),
            TokenKind::DotDotEq => write!(f, "`..=`"),
            TokenKind::DotDotLt => write!(f, "`..<`"),
            TokenKind::DotDot => write!(f, "`..`"),
            TokenKind::DotLBrace => write!(f, "`.{{`"),
            TokenKind::DotAt => write!(f, "`.@`"),
            TokenKind::Dot => write!(f, "`.`"),
            TokenKind::At => write!(f, "`@`"),
            TokenKind::QuestionBang => write!(f, "`?!`"),
            TokenKind::BangBang => write!(f, "`!!`"),
            TokenKind::QuestionQuestion => write!(f, "`??`"),
            TokenKind::Question => write!(f, "`?`"),
            TokenKind::PipeGt => write!(f, "`|>`"),
            TokenKind::LtPipe => write!(f, "`<|`"),
            TokenKind::GtGt => write!(f, "`>>`"),
            TokenKind::LtLt => write!(f, "`<<`"),
            TokenKind::Plus => write!(f, "`+`"),
            TokenKind::Minus => write!(f, "`-`"),
            TokenKind::Star => write!(f, "`*`"),
            TokenKind::Slash => write!(f, "`/`"),
            TokenKind::Percent => write!(f, "`%`"),
            TokenKind::Concat => write!(f, "`<>`"),
            TokenKind::EqEq => write!(f, "`==`"),
            TokenKind::BangEq => write!(f, "`!=`"),
            TokenKind::LtEq => write!(f, "`<=`"),
            TokenKind::Lt => write!(f, "`<`"),
            TokenKind::GtEq => write!(f, "`>=`"),
            TokenKind::Gt => write!(f, "`>`"),
            TokenKind::Semi => write!(f, "`;`"),
            TokenKind::Comma => write!(f, "`,`"),
            TokenKind::LParen => write!(f, "`(`"),
            TokenKind::RParen => write!(f, "`)`"),
            TokenKind::LBrace => write!(f, "`{{`"),
            TokenKind::RBrace => write!(f, "`}}`"),
            TokenKind::LBracket => write!(f, "`[`"),
            TokenKind::RBracket => write!(f, "`]`"),
            TokenKind::Eof => write!(f, "end of file"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    /// 1-based line number of the token's start.
    pub line: u32,
    /// 1-based column number of the token's start.
    pub col: u32,
    /// True if at least one newline appeared between the previous token and this one.
    pub preceded_by_newline: bool,
    /// True if any whitespace or comment appeared immediately before this token.
    pub preceded_by_space: bool,
}
