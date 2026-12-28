pub mod json;

use milo_syntax::Span;
use std::collections::HashMap;
use std::fmt;

/// Unique identifier for a compiled function (top-level or lifted closure).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FnId(pub u32);

/// Unique identifier for an algebraic constructor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CtorId(pub u32);

/// Reserved prelude constructor IDs shared across HIR and all backends.
pub const CTOR_NIL: CtorId = CtorId(0);
pub const CTOR_CONS: CtorId = CtorId(1);
pub const CTOR_SOME: CtorId = CtorId(2);
pub const CTOR_NONE: CtorId = CtorId(3);
pub const CTOR_OK: CtorId = CtorId(4);
pub const CTOR_ERR: CtorId = CtorId(5);
pub const CTOR_CONTINUE: CtorId = CtorId(6);
pub const CTOR_BREAK: CtorId = CtorId(7);
pub const CTOR_LESS: CtorId = CtorId(8);
pub const CTOR_EQUAL: CtorId = CtorId(9);
pub const CTOR_GREATER: CtorId = CtorId(10);
/// The cases of `IoError` that the runtime gives.
pub const CTOR_BROKEN_PIPE: CtorId = CtorId(11);
pub const CTOR_OTHER: CtorId = CtorId(12);

#[derive(Debug, Clone)]
pub struct IrCtor {
    pub id: CtorId,
    pub name: String,
    pub arity: u16,
    pub is_prelude: bool,
}

/// Returns the fixed table of prelude constructors (`CtorId(0..=12)`).
pub fn prelude_ctors() -> Vec<IrCtor> {
    vec![
        IrCtor { id: CTOR_NIL, name: "Nil".into(), arity: 0, is_prelude: true },
        IrCtor { id: CTOR_CONS, name: "Cons".into(), arity: 2, is_prelude: true },
        IrCtor { id: CTOR_SOME, name: "Some".into(), arity: 1, is_prelude: true },
        IrCtor { id: CTOR_NONE, name: "None".into(), arity: 0, is_prelude: true },
        IrCtor { id: CTOR_OK, name: "Ok".into(), arity: 1, is_prelude: true },
        IrCtor { id: CTOR_ERR, name: "Err".into(), arity: 1, is_prelude: true },
        IrCtor { id: CTOR_CONTINUE, name: "Continue".into(), arity: 1, is_prelude: true },
        IrCtor { id: CTOR_BREAK, name: "Break".into(), arity: 1, is_prelude: true },
        IrCtor { id: CTOR_LESS, name: "Less".into(), arity: 0, is_prelude: true },
        IrCtor { id: CTOR_EQUAL, name: "Equal".into(), arity: 0, is_prelude: true },
        IrCtor { id: CTOR_GREATER, name: "Greater".into(), arity: 0, is_prelude: true },
        IrCtor { id: CTOR_BROKEN_PIPE, name: "BrokenPipe".into(), arity: 0, is_prelude: true },
        IrCtor { id: CTOR_OTHER, name: "Other".into(), arity: 1, is_prelude: true },
    ]
}

/// Lexical block identifier — preserves control-flow hygiene for block-scoped `?`
/// and future macro expansion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BlockId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BuiltinId {
    Println,
    Eprintln,
    Panic,
    Show,
    /// Writes a string to the output, without a new line.
    PrintOut,
    PrintErr,
    /// A string as the source writes it, with its quotes.
    Quoted,
    /// The first character of a string and what is after it, as `Nil | Cons String String`.
    FirstPiece,
    /// A number for an `Int`, `Float`, `String` or atom. Equal ones have the same.
    HashOf,
    ReadLine,
    Args,
    Now,
    Entropy,
    // The ones of `std`, which are `milo-vm`'s `library.rs`.
    TextLength,
    TextChars,
    TextLines,
    TextTrim,
    TextLower,
    TextUpper,
    TextSplit,
    TextSplitFirst,
    TextSplitChars,
    TextReplace,
    TextHas,
    TextCutStart,
    TextCutEnd,
    IntParse,
    FloatParse,
    FloatFromInt,
    FloatToInt,
    FloatFloor,
    FloatCeil,
    FloatRound,
    FloatSqrt,
    FloatSin,
    FloatCos,
    FloatTan,
    FloatAsin,
    FloatAcos,
    FloatAtan,
    FloatExp,
    FloatLn,
    FloatLog2,
    FloatLog10,
    FloatAtan2,
    FloatPow,
    FloatHypot,
    AtomName,
}

impl BuiltinId {
    pub const ALL: [BuiltinId; 48] = [
        BuiltinId::Println,
        BuiltinId::Eprintln,
        BuiltinId::Panic,
        BuiltinId::Show,
        BuiltinId::PrintOut,
        BuiltinId::PrintErr,
        BuiltinId::Quoted,
        BuiltinId::FirstPiece,
        BuiltinId::HashOf,
        BuiltinId::ReadLine,
        BuiltinId::Args,
        BuiltinId::Now,
        BuiltinId::Entropy,
        BuiltinId::TextLength,
        BuiltinId::TextChars,
        BuiltinId::TextLines,
        BuiltinId::TextTrim,
        BuiltinId::TextLower,
        BuiltinId::TextUpper,
        BuiltinId::TextSplit,
        BuiltinId::TextSplitFirst,
        BuiltinId::TextSplitChars,
        BuiltinId::TextReplace,
        BuiltinId::TextHas,
        BuiltinId::TextCutStart,
        BuiltinId::TextCutEnd,
        BuiltinId::IntParse,
        BuiltinId::FloatParse,
        BuiltinId::FloatFromInt,
        BuiltinId::FloatToInt,
        BuiltinId::FloatFloor,
        BuiltinId::FloatCeil,
        BuiltinId::FloatRound,
        BuiltinId::FloatSqrt,
        BuiltinId::FloatSin,
        BuiltinId::FloatCos,
        BuiltinId::FloatTan,
        BuiltinId::FloatAsin,
        BuiltinId::FloatAcos,
        BuiltinId::FloatAtan,
        BuiltinId::FloatExp,
        BuiltinId::FloatLn,
        BuiltinId::FloatLog2,
        BuiltinId::FloatLog10,
        BuiltinId::FloatAtan2,
        BuiltinId::FloatPow,
        BuiltinId::FloatHypot,
        BuiltinId::AtomName,
    ];

    /// The one that `std` declares with `@builtin`, by where it is: `std.string.trim`.
    pub fn of_std(path: &str) -> Option<BuiltinId> {
        Self::ALL.into_iter().find(|b| b.is_of_std() && b.name() == path)
    }

    /// These only give a result.
    pub fn is_of_std(self) -> bool {
        self.name().starts_with("std.")
    }

    pub fn name(self) -> &'static str {
        match self {
            BuiltinId::Println => "println",
            BuiltinId::Eprintln => "eprintln",
            BuiltinId::Panic => "panic",
            BuiltinId::Show => "show",
            BuiltinId::PrintOut => "print_out",
            BuiltinId::PrintErr => "print_err",
            BuiltinId::Quoted => "quoted",
            BuiltinId::TextLength => "std.string.length",
            BuiltinId::TextChars => "std.string.chars",
            BuiltinId::TextLines => "std.string.lines",
            BuiltinId::TextTrim => "std.string.trim",
            BuiltinId::TextLower => "std.string.to_lower",
            BuiltinId::TextUpper => "std.string.to_upper",
            BuiltinId::TextSplit => "std.string.split_text",
            BuiltinId::TextSplitFirst => "std.string.split_first",
            BuiltinId::TextSplitChars => "std.string.split_chars",
            BuiltinId::TextReplace => "std.string.replace_text",
            BuiltinId::TextHas => "std.string.has_text",
            BuiltinId::TextCutStart => "std.string.cut_start",
            BuiltinId::TextCutEnd => "std.string.cut_end",
            BuiltinId::IntParse => "std.int.parse",
            BuiltinId::FloatParse => "std.float.parse",
            BuiltinId::FloatFromInt => "std.float.from_int",
            BuiltinId::FloatToInt => "std.float.to_int",
            BuiltinId::FloatFloor => "std.float.floor",
            BuiltinId::FloatCeil => "std.float.ceil",
            BuiltinId::FloatRound => "std.float.round",
            BuiltinId::FloatSqrt => "std.float.sqrt",
            BuiltinId::FloatSin => "std.math.sin",
            BuiltinId::FloatCos => "std.math.cos",
            BuiltinId::FloatTan => "std.math.tan",
            BuiltinId::FloatAsin => "std.math.asin",
            BuiltinId::FloatAcos => "std.math.acos",
            BuiltinId::FloatAtan => "std.math.atan",
            BuiltinId::FloatExp => "std.math.exp",
            BuiltinId::FloatLn => "std.math.ln",
            BuiltinId::FloatLog2 => "std.math.log2",
            BuiltinId::FloatLog10 => "std.math.log10",
            BuiltinId::FloatAtan2 => "std.math.atan2_pair",
            BuiltinId::FloatPow => "std.math.pow_pair",
            BuiltinId::FloatHypot => "std.math.hypot_pair",
            BuiltinId::AtomName => "std.atom.name",
            BuiltinId::FirstPiece => "first_piece",
            BuiltinId::HashOf => "hash_of",
            BuiltinId::ReadLine => "next_line",
            BuiltinId::Args => "given_args",
            BuiltinId::Now => "time_now",
            BuiltinId::Entropy => "random_bits",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IrUnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IrBinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Concat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    /// On two `Int`s. The language has no operator for these: only passes make them.
    Bits(BitOp),
}

/// What a machine has an instruction for, and that can't fail.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BitOp {
    And,
    Or,
    Xor,
    /// By the last six bits of the second. What doesn't fit is lost.
    Shl,
    /// The same to the right, where the sign stays.
    Shr,
    Min,
    Max,
}

impl BitOp {
    pub fn of(self, a: i64, b: i64) -> i64 {
        match self {
            BitOp::And => a & b,
            BitOp::Or => a | b,
            BitOp::Xor => a ^ b,
            BitOp::Shl => a.wrapping_shl(b as u32),
            BitOp::Shr => a.wrapping_shr(b as u32),
            BitOp::Min => a.min(b),
            BitOp::Max => a.max(b),
        }
    }
}

/// How an outer variable is captured by a closure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CaptureSource {
    /// Captured from the immediately enclosing function's local slot.
    Local(u16),
    /// Re-captured from the immediately enclosing function's capture slot.
    Capture(u16),
    /// The immediately enclosing function, or one that it is mutually recursive with.
    Sibling(FnId),
}

/// Runtime type tag for type-testing patterns (`(x: Int)`, `x is Shape`, `x is Int | String`).
#[derive(Debug, Clone, PartialEq)]
pub enum IrTypeTag {
    Int,
    Float,
    Number,
    Bool,
    BoolLit(bool),
    String,
    Atom,
    AtomLit(String),
    IntLit(i64),
    FloatLit(f64),
    StringLit(String),
    Unit,
    /// Any list, whatever its elements: a test has a fixed cost.
    List,
    Fn,
    Any,
    Ctor(CtorId),
    /// A constructor whose payloads are checked too (`Some Int`).
    CtorOf(CtorId, Vec<IrTypeTag>),
    Tuple(Vec<IrTypeTag>),
    Union(Vec<IrTypeTag>),
    /// A module with these fields: the name, whether it may be absent, and the field's test.
    Module(Vec<(String, bool, IrTypeTag)>),
    /// Every one of these (`A & B`).
    All(Vec<IrTypeTag>),
    /// None of this (`A \ B` is `All [A, Not B]`).
    Not(Box<IrTypeTag>),
}

/// Lowered pattern in Core IR.
#[derive(Debug, Clone)]
pub enum IrPat {
    Wild,
    Bind(u16),
    Int(i64),
    Float(f64),
    Bool(bool),
    String(String),
    Atom(String),
    Unit,
    Tuple(Vec<IrPat>),
    Ctor {
        ctor_id: CtorId,
        args: Vec<IrPat>,
    },
    TypeTest {
        pat: Box<IrPat>,
        tag: IrTypeTag,
    },
    Range {
        inclusive: bool,
        start: Box<IrExpr>,
        end: Box<IrExpr>,
    },
    Or(Vec<IrPat>),
    As {
        pat: Box<IrPat>,
        slot: u16,
    },
    /// A module with these fields.
    Module(Vec<IrPatField>),
}

/// A field of a module pattern.
#[derive(Debug, Clone)]
pub struct IrPatField {
    pub name: String,
    pub slot: u16,
    /// The test for the field's written type, if it has one.
    pub tag: Option<IrTypeTag>,
    pub kind: IrPatFieldKind,
}

#[derive(Debug, Clone)]
pub enum IrPatFieldKind {
    /// Without the field, the pattern doesn't match.
    Required,
    /// `slot` gets `Some` of the field, or `None`.
    Optional,
    /// Evaluated if the field is absent, once the rest of the pattern matches.
    Default(IrExpr),
}

#[derive(Debug, Clone)]
pub struct IrBranch {
    pub pat: IrPat,
    pub guard: Option<IrExpr>,
    pub body: IrExpr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct IrFn {
    pub id: FnId,
    pub name: String,
    pub arity: u16,
    pub num_locals: u16,
    pub body: IrExpr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct IrGlobal {
    pub slot: u16,
    pub name: String,
    pub is_fn: bool,
    pub init: Option<IrExpr>,
    pub fn_id: Option<FnId>,
    /// The members of this module, or of the one that this function makes from modules like it,
    /// do what the runtime does.
    pub native: Option<Native>,
    pub span: Span,
}

/// What a module of the prelude is the same as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Native {
    /// `show` is `BuiltinId::Show`.
    Show,
    /// `eq` is `IrBinOp::Eq`.
    Eq,
    /// `compare` gives `Less` if `IrBinOp::Lt` holds, and so on.
    Order,
    /// The same for `Less`, but it also gives `Greater` for a NaN, which nothing is greater than.
    FloatOrder,
    /// `write` is `BuiltinId::PrintOut`, if it was made from the root.
    Out,
    /// `write` is `BuiltinId::PrintErr`, if it was made from the root.
    Err,
    /// `panic` is `BuiltinId::Panic`.
    Root,
    /// `uncons`, again and again, gives what `IrExprKind::For` does.
    Walk,
    /// `map` is `ListFn::Map`.
    Lists,
    /// This is a function of `std`, and not a module.
    List(ListFn),
}

/// The functions on lists that pipelines are made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ListFn {
    /// `fold xs init f`
    Fold,
    Map,
    Filter,
    FilterMap,
    /// `to_list range`
    Counted,
}

#[derive(Debug, Clone)]
pub struct IrTest {
    pub name: String,
    pub fn_id: FnId,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct IrExpect {
    pub name: String,
    pub actual_global: u16,
    pub expected: IrExpr,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct IrProgram {
    pub constructors: Vec<IrCtor>,
    pub functions: Vec<IrFn>,
    pub globals: Vec<IrGlobal>,
    /// Slots of the top-level values, each after the values it needs. Functions are not
    /// listed: they are ready before any value is evaluated.
    pub init_order: Vec<u16>,
    pub main_fn: Option<FnId>,
    pub tests: Vec<IrTest>,
    pub expects: Vec<IrExpect>,
    /// The functions on lists that `Native` knows, and the copies of them that a pass made.
    pub list_fns: HashMap<FnId, ListCopy>,
}

/// A function on lists with some of its parameters filled in.
#[derive(Debug, Clone)]
pub struct ListCopy {
    pub of: ListFn,
    /// For each parameter, what it is if the function doesn't take it any more.
    pub given: Vec<Option<IrExprKind>>,
}

#[derive(Debug, Clone)]
pub enum IrStmt {
    StoreLocal { slot: u16, value: IrExpr },
    Expr(IrExpr),
}

#[derive(Debug)]
pub struct IrExpr {
    pub kind: IrExprKind,
    pub span: Span,
}

/// A long list is as deep as it is long, so copying it must not take stack for each item.
impl Clone for IrExpr {
    fn clone(&self) -> IrExpr {
        let mut cells = Vec::new();
        let mut e = self;
        while let IrExprKind::MakeCtor { ctor_id: CTOR_CONS, args } = &e.kind {
            let [head, tail] = &args[..] else { break };
            cells.push((head.clone(), e.span));
            e = tail;
        }
        let end = IrExpr { kind: e.kind.clone(), span: e.span };
        cells.into_iter().rev().fold(end, |tail, (head, span)| {
            IrExprKind::MakeCtor { ctor_id: CTOR_CONS, args: vec![head, tail] }.at(span)
        })
    }
}

#[derive(Debug, Clone)]
pub enum IrExprKind {
    Int(i64),
    Float(f64),
    Bool(bool),
    String(String),
    Atom(String),
    Unit,
    Local(u16),
    Capture(u16),
    /// The function being run, or one that it is mutually recursive with. Such functions
    /// have the same captures, so it is made from the ones at hand.
    Sibling(FnId),
    Global(u16),
    Builtin(BuiltinId),
    MakeClosure {
        fn_id: FnId,
        captures: Vec<CaptureSource>,
    },
    MakeCtor {
        ctor_id: CtorId,
        args: Vec<IrExpr>,
    },
    CtorFn(CtorId),
    ConcatAll(Vec<IrExpr>),
    Range {
        inclusive: bool,
        start: Box<IrExpr>,
        end: Box<IrExpr>,
    },
    For {
        pat: IrPat,
        source: Box<IrExpr>,
        body: Box<IrExpr>,
    },
    /// `body` again and again, with what it gave the last time in `slot`, and `init` at first. It
    /// only ends by leaving a block around it, so it gives nothing itself.
    Loop {
        slot: u16,
        init: Box<IrExpr>,
        body: Box<IrExpr>,
    },
    Case {
        scrutinee: Box<IrExpr>,
        branches: Vec<IrBranch>,
        /// `false` for `case` (non-exhaustive panics), `true` for `with` (unmatched passes through).
        pass_through: bool,
    },
    Tuple(Vec<IrExpr>),
    TupleGet {
        tuple: Box<IrExpr>,
        index: u16,
    },
    MakeModule(Vec<IrField>),
    GetField {
        module: Box<IrExpr>,
        name: String,
    },
    Unary {
        op: IrUnaryOp,
        expr: Box<IrExpr>,
    },
    Binary {
        op: IrBinOp,
        lhs: Box<IrExpr>,
        rhs: Box<IrExpr>,
    },
    If {
        cond: Box<IrExpr>,
        then_branch: Box<IrExpr>,
        else_branch: Box<IrExpr>,
    },
    Block {
        id: BlockId,
        stmts: Vec<IrStmt>,
        result: Box<IrExpr>,
    },
    Call {
        callee: Box<IrExpr>,
        args: Vec<IrExpr>,
        is_tail: bool,
    },
    Todo(Option<Box<IrExpr>>),
    /// `fast`, which is a call of a function of the program that isn't a tail call. If that stops
    /// the program, it doesn't, and this is `slow`. The two give the same for the same arguments,
    /// but `fast` may stop with another error, or where `slow` doesn't. Nobody sees that `fast`
    /// ran, so it has no effects.
    Attempt {
        fast: Box<IrExpr>,
        slow: Box<IrExpr>,
    },
    EarlyReturn {
        /// `Some(block_id)` for block-scoped `?`, `None` for function-scoped `?!`.
        target: Option<BlockId>,
        value: Box<IrExpr>,
    },
}

/// A field of a new module.
#[derive(Debug, Clone)]
pub struct IrField {
    pub name: String,
    pub value: IrExpr,
    /// `value` is a module that may have the field: copy it from there if it does.
    pub if_present: bool,
}

impl IrExprKind {
    pub fn at(self, span: Span) -> IrExpr {
        IrExpr { kind: self, span }
    }
}

impl IrExpr {
    /// Visit the direct subexpressions, including the bounds of range patterns and guards.
    /// The body of a closure is not one: it belongs to its `IrFn`.
    pub fn for_each_child<'a>(&'a self, f: &mut dyn FnMut(&'a IrExpr)) {
        match &self.kind {
            IrExprKind::Int(_)
            | IrExprKind::Float(_)
            | IrExprKind::Bool(_)
            | IrExprKind::String(_)
            | IrExprKind::Atom(_)
            | IrExprKind::Unit
            | IrExprKind::Local(_)
            | IrExprKind::Capture(_)
            | IrExprKind::Sibling(_)
            | IrExprKind::Global(_)
            | IrExprKind::Builtin(_)
            | IrExprKind::MakeClosure { .. }
            | IrExprKind::CtorFn(_) => {}
            IrExprKind::MakeCtor { args: es, .. }
            | IrExprKind::ConcatAll(es)
            | IrExprKind::Tuple(es) => es.iter().for_each(f),
            IrExprKind::Range { start: a, end: b, .. } | IrExprKind::Binary { lhs: a, rhs: b, .. } | IrExprKind::Loop { init: a, body: b, .. } => {
                f(a);
                f(b);
            }
            IrExprKind::Attempt { fast, slow } => {
                f(fast);
                f(slow);
            }
            IrExprKind::For { pat, source, body } => {
                pat.for_each_expr(f);
                f(source);
                f(body);
            }
            IrExprKind::Case { scrutinee, branches, .. } => {
                f(scrutinee);
                for b in branches {
                    b.pat.for_each_expr(f);
                    if let Some(g) = &b.guard {
                        f(g);
                    }
                    f(&b.body);
                }
            }
            IrExprKind::MakeModule(fields) => fields.iter().for_each(|x| f(&x.value)),
            IrExprKind::TupleGet { tuple: e, .. }
            | IrExprKind::GetField { module: e, .. }
            | IrExprKind::Unary { expr: e, .. }
            | IrExprKind::EarlyReturn { value: e, .. } => f(e),
            IrExprKind::If { cond, then_branch, else_branch } => {
                f(cond);
                f(then_branch);
                f(else_branch);
            }
            IrExprKind::Block { stmts, result, .. } => {
                for s in stmts {
                    match s {
                        IrStmt::StoreLocal { value, .. } | IrStmt::Expr(value) => f(value),
                    }
                }
                f(result);
            }
            IrExprKind::Call { callee, args, .. } => {
                f(callee);
                args.iter().for_each(f);
            }
            IrExprKind::Todo(e) => {
                if let Some(e) = e {
                    f(e);
                }
            }
        }
    }

    /// `for_each_child`, to change them.
    pub fn for_each_child_mut(&mut self, f: &mut dyn FnMut(&mut IrExpr)) {
        match &mut self.kind {
            IrExprKind::Int(_)
            | IrExprKind::Float(_)
            | IrExprKind::Bool(_)
            | IrExprKind::String(_)
            | IrExprKind::Atom(_)
            | IrExprKind::Unit
            | IrExprKind::Local(_)
            | IrExprKind::Capture(_)
            | IrExprKind::Sibling(_)
            | IrExprKind::Global(_)
            | IrExprKind::Builtin(_)
            | IrExprKind::MakeClosure { .. }
            | IrExprKind::CtorFn(_) => {}
            IrExprKind::MakeCtor { args: es, .. }
            | IrExprKind::ConcatAll(es)
            | IrExprKind::Tuple(es) => es.iter_mut().for_each(f),
            IrExprKind::Range { start: a, end: b, .. } | IrExprKind::Binary { lhs: a, rhs: b, .. } | IrExprKind::Loop { init: a, body: b, .. } => {
                f(a);
                f(b);
            }
            IrExprKind::Attempt { fast, slow } => {
                f(fast);
                f(slow);
            }
            IrExprKind::For { pat, source, body } => {
                pat.for_each_expr_mut(f);
                f(source);
                f(body);
            }
            IrExprKind::Case { scrutinee, branches, .. } => {
                f(scrutinee);
                for b in branches {
                    b.pat.for_each_expr_mut(f);
                    if let Some(g) = &mut b.guard {
                        f(g);
                    }
                    f(&mut b.body);
                }
            }
            IrExprKind::MakeModule(fields) => fields.iter_mut().for_each(|x| f(&mut x.value)),
            IrExprKind::TupleGet { tuple: e, .. }
            | IrExprKind::GetField { module: e, .. }
            | IrExprKind::Unary { expr: e, .. }
            | IrExprKind::EarlyReturn { value: e, .. } => f(e),
            IrExprKind::If { cond, then_branch, else_branch } => {
                f(cond);
                f(then_branch);
                f(else_branch);
            }
            IrExprKind::Block { stmts, result, .. } => {
                for s in stmts {
                    match s {
                        IrStmt::StoreLocal { value, .. } | IrStmt::Expr(value) => f(value),
                    }
                }
                f(result);
            }
            IrExprKind::Call { callee, args, .. } => {
                f(callee);
                args.iter_mut().for_each(f);
            }
            IrExprKind::Todo(e) => {
                if let Some(e) = e {
                    f(e);
                }
            }
        }
    }
}

impl IrPat {
    /// Visit the locals that the pattern binds.
    pub fn for_each_slot_mut(&mut self, f: &mut dyn FnMut(&mut u16)) {
        match self {
            IrPat::Bind(s) => f(s),
            IrPat::As { pat, slot } => {
                pat.for_each_slot_mut(f);
                f(slot);
            }
            IrPat::Tuple(ps) | IrPat::Or(ps) | IrPat::Ctor { args: ps, .. } => ps.iter_mut().for_each(|p| p.for_each_slot_mut(f)),
            IrPat::TypeTest { pat, .. } => pat.for_each_slot_mut(f),
            IrPat::Module(fields) => fields.iter_mut().for_each(|x| f(&mut x.slot)),
            _ => {}
        }
    }

    /// Visit the expressions a pattern evaluates: range bounds and defaults.
    pub fn for_each_expr<'a>(&'a self, f: &mut dyn FnMut(&'a IrExpr)) {
        match self {
            IrPat::Range { start, end, .. } => {
                f(start);
                f(end);
            }
            IrPat::Tuple(ps) | IrPat::Or(ps) | IrPat::Ctor { args: ps, .. } => {
                for p in ps {
                    p.for_each_expr(f);
                }
            }
            IrPat::TypeTest { pat, .. } | IrPat::As { pat, .. } => pat.for_each_expr(f),
            IrPat::Module(fields) => {
                for field in fields {
                    if let IrPatFieldKind::Default(e) = &field.kind {
                        f(e);
                    }
                }
            }
            IrPat::Wild
            | IrPat::Bind(_)
            | IrPat::Int(_)
            | IrPat::Float(_)
            | IrPat::Bool(_)
            | IrPat::String(_)
            | IrPat::Atom(_)
            | IrPat::Unit => {}
        }
    }

    /// `for_each_expr`, to change them.
    pub fn for_each_expr_mut(&mut self, f: &mut dyn FnMut(&mut IrExpr)) {
        match self {
            IrPat::Range { start, end, .. } => {
                f(start);
                f(end);
            }
            IrPat::Tuple(ps) | IrPat::Or(ps) | IrPat::Ctor { args: ps, .. } => {
                for p in ps {
                    p.for_each_expr_mut(f);
                }
            }
            IrPat::TypeTest { pat, .. } | IrPat::As { pat, .. } => pat.for_each_expr_mut(f),
            IrPat::Module(fields) => {
                for field in fields {
                    if let IrPatFieldKind::Default(e) = &mut field.kind {
                        f(e);
                    }
                }
            }
            IrPat::Wild
            | IrPat::Bind(_)
            | IrPat::Int(_)
            | IrPat::Float(_)
            | IrPat::Bool(_)
            | IrPat::String(_)
            | IrPat::Atom(_)
            | IrPat::Unit => {}
        }
    }
}

impl IrProgram {
    pub fn dump(&self) -> String {
        self.dump_with(&|_| String::new())
    }

    /// `dump`, with what `note` says about each function after its name.
    pub fn dump_with(&self, note: &dyn Fn(FnId) -> String) -> String {
        let mut out = String::new();
        for c in &self.constructors {
            if !c.is_prelude {
                out.push_str(&format!("ctor #{} {} (arity={})\n", c.id.0, c.name, c.arity));
            }
        }
        for g in &self.globals {
            if let Some(fid) = g.fn_id {
                out.push_str(&format!("global #{} {} = fn#{}\n", g.slot, g.name, fid.0));
            } else {
                out.push_str(&format!("global #{} {} = <value>\n", g.slot, g.name));
            }
        }
        for f in &self.functions {
            out.push_str(&format!(
                "\nfn#{} {} (arity={}, locals={}){}:\n  {}\n",
                f.id.0,
                f.name,
                f.arity,
                f.num_locals,
                note(f.id),
                fmt_expr(&f.body, &self.constructors)
            ));
        }
        out
    }
}

fn ctor_name(ctors: &[IrCtor], id: CtorId) -> &str {
    ctors
        .get(id.0 as usize)
        .map(|c| c.name.as_str())
        .unwrap_or("?")
}

fn fmt_pat(p: &IrPat, ctors: &[IrCtor]) -> String {
    match p {
        IrPat::Wild => "_".into(),
        IrPat::Bind(s) => format!("local#{s}"),
        IrPat::Int(n) => n.to_string(),
        IrPat::Float(x) => format!("{x:?}"),
        IrPat::Bool(b) => if *b { "True" } else { "False" }.into(),
        IrPat::String(s) => format!("{s:?}"),
        IrPat::Atom(a) => format!("${a}"),
        IrPat::Unit => "()".into(),
        IrPat::Tuple(ps) => {
            let parts: Vec<_> = ps.iter().map(|x| fmt_pat(x, ctors)).collect();
            format!("({})", parts.join(", "))
        }
        IrPat::Ctor { ctor_id, args } => {
            let name = ctor_name(ctors, *ctor_id);
            if args.is_empty() {
                name.into()
            } else {
                let parts: Vec<_> = args.iter().map(|x| fmt_pat(x, ctors)).collect();
                format!("({name} {})", parts.join(" "))
            }
        }
        IrPat::TypeTest { pat, tag } => format!("({}: {tag:?})", fmt_pat(pat, ctors)),
        IrPat::Range {
            inclusive,
            start,
            end,
        } => {
            let op = if *inclusive { "..=" } else { "..<" };
            format!(
                "({}{op}{})",
                fmt_expr(start, ctors),
                fmt_expr(end, ctors)
            )
        }
        IrPat::Or(ps) => {
            let parts: Vec<_> = ps.iter().map(|x| fmt_pat(x, ctors)).collect();
            format!("({})", parts.join(" | "))
        }
        IrPat::As { pat, slot } => format!("({} as local#{slot})", fmt_pat(pat, ctors)),
        IrPat::Module(fields) => {
            let show = |f: &IrPatField| {
                let tag = f.tag.as_ref().map(|t| format!(": {t:?}")).unwrap_or_default();
                let (mark, default) = match &f.kind {
                    IrPatFieldKind::Required => ("", String::new()),
                    IrPatFieldKind::Optional => ("?", String::new()),
                    IrPatFieldKind::Default(e) => ("", format!(" else {}", fmt_expr(e, ctors))),
                };
                format!("{}{mark} = local#{}{tag}{default}", f.name, f.slot)
            };
            format!("{{ {} }}", fields.iter().map(show).collect::<Vec<_>>().join("; "))
        }
    }
}

fn fmt_expr(e: &IrExpr, ctors: &[IrCtor]) -> String {
    match &e.kind {
        IrExprKind::Int(n) => n.to_string(),
        IrExprKind::Float(x) => format!("{x:?}"),
        IrExprKind::Bool(b) => if *b { "True" } else { "False" }.into(),
        IrExprKind::String(s) => format!("{s:?}"),
        IrExprKind::Atom(a) => format!("${a}"),
        IrExprKind::Unit => "()".into(),
        IrExprKind::Local(s) => format!("local#{s}"),
        IrExprKind::Capture(c) => format!("cap#{c}"),
        IrExprKind::Sibling(id) => format!("sibling(fn#{})", id.0),
        IrExprKind::Global(g) => format!("global#{g}"),
        IrExprKind::Builtin(b) => format!("builtin:{}", b.name()),
        IrExprKind::MakeClosure { fn_id, captures } => {
            format!("closure(fn#{}, caps={})", fn_id.0, captures.len())
        }
        IrExprKind::MakeCtor { ctor_id, args } => {
            let name = ctor_name(ctors, *ctor_id);
            if args.is_empty() {
                format!("ctor({name})")
            } else {
                let a: Vec<_> = args.iter().map(|x| fmt_expr(x, ctors)).collect();
                format!("ctor({name} [{}])", a.join(", "))
            }
        }
        IrExprKind::CtorFn(id) => format!("ctor_fn({})", ctor_name(ctors, *id)),
        IrExprKind::ConcatAll(parts) => {
            let a: Vec<_> = parts.iter().map(|x| fmt_expr(x, ctors)).collect();
            format!("(concat_all [{}])", a.join(", "))
        }
        IrExprKind::Range {
            inclusive,
            start,
            end,
        } => {
            let op = if *inclusive { "..=" } else { "..<" };
            format!(
                "(range {} {op} {})",
                fmt_expr(start, ctors),
                fmt_expr(end, ctors)
            )
        }
        IrExprKind::For { pat, source, body } => {
            format!(
                "(for {} in {} => {})",
                fmt_pat(pat, ctors),
                fmt_expr(source, ctors),
                fmt_expr(body, ctors)
            )
        }
        IrExprKind::Loop { slot, init, body } => format!("(loop %{slot} = {} => {})", fmt_expr(init, ctors), fmt_expr(body, ctors)),
        IrExprKind::Case {
            scrutinee,
            branches,
            pass_through,
        } => {
            let kw = if *pass_through { "with" } else { "case" };
            let bs: Vec<_> = branches
                .iter()
                .map(|b| {
                    let g = b
                        .guard
                        .as_ref()
                        .map(|g| format!(" if {}", fmt_expr(g, ctors)))
                        .unwrap_or_default();
                    format!(
                        "{}{g} => {}",
                        fmt_pat(&b.pat, ctors),
                        fmt_expr(&b.body, ctors)
                    )
                })
                .collect();
            format!(
                "({kw} {} [{}])",
                fmt_expr(scrutinee, ctors),
                bs.join(" | ")
            )
        }
        IrExprKind::Tuple(items) => {
            let parts: Vec<_> = items.iter().map(|x| fmt_expr(x, ctors)).collect();
            format!("({})", parts.join(", "))
        }
        IrExprKind::TupleGet { tuple, index } => format!("{}.{}", fmt_expr(tuple, ctors), index),
        IrExprKind::MakeModule(fields) => {
            let field = |f: &IrField| {
                let op = if f.if_present { "?=" } else { "=" };
                format!("{} {op} {}", f.name, fmt_expr(&f.value, ctors))
            };
            let parts: Vec<_> = fields.iter().map(field).collect();
            format!("(module [{}])", parts.join("; "))
        }
        IrExprKind::GetField { module, name } => format!("{}.{name}", fmt_expr(module, ctors)),
        IrExprKind::Unary { op, expr } => format!("({op:?} {})", fmt_expr(expr, ctors)),
        IrExprKind::Binary { op, lhs, rhs } => {
            format!("({} {op:?} {})", fmt_expr(lhs, ctors), fmt_expr(rhs, ctors))
        }
        IrExprKind::If {
            cond,
            then_branch,
            else_branch,
        } => format!(
            "(if {} then {} else {})",
            fmt_expr(cond, ctors),
            fmt_expr(then_branch, ctors),
            fmt_expr(else_branch, ctors)
        ),
        IrExprKind::Block { id, stmts, result } => {
            format!(
                "(block#{} [{} stmts] => {})",
                id.0,
                stmts.len(),
                fmt_expr(result, ctors)
            )
        }
        IrExprKind::Call {
            callee,
            args,
            is_tail,
        } => {
            let tag = if *is_tail { "tail_call" } else { "call" };
            let a: Vec<_> = args.iter().map(|x| fmt_expr(x, ctors)).collect();
            format!("({tag} {} [{}])", fmt_expr(callee, ctors), a.join(", "))
        }
        IrExprKind::Todo(_) => "todo".into(),
        IrExprKind::Attempt { fast, slow } => format!("(attempt {} else {})", fmt_expr(fast, ctors), fmt_expr(slow, ctors)),
        IrExprKind::EarlyReturn { target, value } => match target {
            Some(bid) => format!("(break#{} {})", bid.0, fmt_expr(value, ctors)),
            None => format!("(return {})", fmt_expr(value, ctors)),
        },
    }
}

impl fmt::Display for IrProgram {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.dump())
    }
}
