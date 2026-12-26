use crate::names::Names;
use crate::span::Span;

#[derive(Debug, Clone, PartialEq)]
pub struct Ident {
    pub name: String,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct File {
    pub module_attrs: Vec<Attr>,
    pub items: Vec<Item>,
    /// Whether a signature anywhere in it has a type that it doesn't say (`T: Type`). Known
    /// once `link` has walked the file.
    pub hides_types: bool,
    /// The program says how to loop over a type, or may: it names `Sequence`.
    pub names_sequence: bool,
    /// The program says how a type of its own fails, or may: it names `Try`.
    pub names_try: bool,
    /// The files that it imports, with `import` or `use`, and where.
    pub imports: Vec<(String, Span)>,
    /// The modules of `std` that it may use.
    pub std: Vec<String>,
    /// What each file calls the names of the program.
    pub names: Names,
    /// What `derive.rs` built, whose text is in a file that nobody wrote.
    pub derived: Vec<crate::derive::Derived>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Attr {
    pub path: Vec<Ident>,
    pub value: Option<Expr>,
    /// The value of `@expect_type`, which is a type.
    pub ty: Option<TypeExpr>,
    pub is_doc_comment: bool,
    pub span: Span,
}

impl Attr {
    /// Whether this is `@name`.
    pub fn is(&self, name: &str) -> bool {
        matches!(&self.path[..], [id] if id.name == name)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    pub attrs: Vec<Attr>,
    pub kind: ItemKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ItemKind {
    Use(UseStmt),
    ModuleDef {
        op: DefOp,
        ascription: Option<(AscribeKind, TypeExpr)>,
        value: Expr,
    },
    TypeDef {
        name: Ident,
        params: Vec<TypeParam>,
        body: TypeExpr,
    },
    QuickEnum {
        name: Ident,
        params: Vec<TypeParam>,
        variants: Vec<CtorDecl>,
    },
    CtorHead(CtorDecl),
    Decl {
        name: Ident,
        ty: TypeExpr,
    },
    Def(Def),
    ImplicitDef {
        implicits: Vec<SigMember>,
        ty: TypeExpr,
        body: Expr,
    },
    ImplicitStmt(Expr),
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeParam {
    pub name: Ident,
    pub kind: Option<TypeExpr>,
    pub span: Span,
}

/// The kind of a type that takes this many types: `Type -> Type`.
pub fn kind_of(takes: usize) -> String {
    match takes {
        0 => "Type".to_string(),
        1 => "Type -> Type".to_string(),
        n => format!("({}) -> Type", vec!["Type"; n].join(", ")),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CtorDecl {
    pub name: Ident,
    pub params: Vec<CtorParam>,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CtorParam {
    Type(TypeExpr),
    Named { name: Ident, ty: TypeExpr, span: Span },
    Untyped(Ident),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefOp {
    Infer, // :=
    Check, // =
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AscribeKind {
    Transparent, // : or ->
    Opaque,      // :>
}

#[derive(Debug, Clone, PartialEq)]
pub struct Def {
    pub lhs: DefLhs,
    pub implicits: Vec<SigMember>,
    pub params: Vec<Pat>,
    pub ret: Option<(AscribeKind, TypeExpr)>,
    pub op: DefOp,
    /// The `:=` or `=`.
    pub op_span: Span,
    pub body: Expr,
}

impl Def {
    /// Whether it runs once for each use. What takes only implicit arguments does too.
    pub fn is_function(&self) -> bool {
        !self.params.is_empty() || !self.implicits.is_empty()
    }

    /// Whether it is a lambda with a name, as in `f := \x => …`. It takes implicits like a
    /// function, but its body never sees its name.
    pub fn is_lambda(&self) -> bool {
        fn makes_one(e: &Expr) -> bool {
            let is_hole = |e: &Expr| matches!(e.kind, ExprKind::Hole);
            match &e.kind {
                ExprKind::Lambda { .. } | ExprKind::MultiLambda(_) | ExprKind::OpRef(_) => true,
                // `(_ * 2)`
                ExprKind::Paren(e) => makes_one(e),
                ExprKind::App { args, .. } => args.iter().any(is_hole),
                ExprKind::Binary { op: BinOp::ComposeRight | BinOp::ComposeLeft, .. } => true,
                ExprKind::Binary { op: BinOp::PipeRight | BinOp::PipeLeft, .. } => false,
                ExprKind::Binary { lhs, rhs, .. } => is_hole(lhs) || is_hole(rhs),
                _ => false,
            }
        }
        !self.is_function() && makes_one(&self.body)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum DefLhs {
    Name(Ident),
    Pat(Pat),
}

#[derive(Debug, Clone, PartialEq)]
pub struct UseStmt {
    pub implicit_only: bool,
    pub target: UseTarget,
    pub clause: UseClause,
    pub except_implicit: bool,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UseTarget {
    Path(Vec<Ident>),
    FilePath(String, Span),
}

#[derive(Debug, Clone, PartialEq)]
pub enum UseClause {
    Default,
    Alias(Ident),
    Wildcard { except: Vec<Ident> },
    Pick(Vec<UsePick>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum UsePick {
    SelfMod(Span),
    Member { name: Ident, alias: Option<Ident>, span: Span },
}

#[derive(Debug, Clone, PartialEq)]
pub enum StrPart {
    Text(String),
    Interp(Expr),
}

#[derive(Debug, Clone, PartialEq)]
pub enum ModuleMember {
    Spread(Expr, Span),
    /// `=cfg.port`, with the name of the member it makes.
    Pun { name: Ident, path: Vec<Ident>, span: Span },
    Item(Item),
    /// A type or constructor of this module, which `link` declared at the top of the file
    /// as `global`. The parser never makes these.
    Type { name: Ident, global: String, ctor: bool, private: bool },
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::Concat => "<>",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::And => "and",
            BinOp::Or => "or",
            BinOp::PipeRight => "|>",
            BinOp::PipeLeft => "<|",
            BinOp::ComposeRight => ">>",
            BinOp::ComposeLeft => "<<",
            BinOp::Coalesce => "??",
        }
    }

    /// The name of the function that the operator is: `(*)`.
    pub fn function_name(self) -> String {
        format!("({})", self.symbol())
    }

    /// Whether a program can define it. The others only move values around, or don't always
    /// evaluate both sides.
    pub fn is_overloadable(self) -> bool {
        use BinOp::*;
        matches!(self, Add | Sub | Mul | Div | Rem | Concat | Eq | Ne | Lt | Le | Gt | Ge)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum ImplicitArg {
    Positional(Expr),
    Named { name: Ident, value: Expr, span: Span },
    Pun(Vec<Ident>, Span),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnaryOp {
    Neg,
    Not,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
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
    And,
    Or,
    PipeRight,   // |>
    PipeLeft,    // <|
    ComposeRight,// >>
    ComposeLeft, // <<
    Coalesce,    // ??
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PostfixOp {
    TryBlock, // ?
    TryFn,    // ?!
    Unwrap,   // !!
}

/// The `!!` of the expression at `span`, for the module that it needs to stop the program.
pub fn unwrap_span(span: Span) -> Span {
    Span { start: span.end - 2, ..span }
}

/// The end of the same `!!`, for the module that says what its error means.
pub fn error_span(span: Span) -> Span {
    Span { start: span.end - 1, ..span }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Branch {
    pub patterns: Vec<Pat>,
    pub as_name: Option<Ident>,
    pub guard: Option<Expr>,
    pub body: Expr,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum IsTarget {
    Pat(Pat),
    Type(TypeExpr),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Stmt {
    Item(Item),
    Expr(Expr),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Expr {
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    String(Vec<StrPart>),
    Atom(String),
    Unit,
    Ident(String),
    UpperIdent(String),
    OpRef(BinOp),
    Hole,
    Todo(Option<Box<Expr>>),
    Import(String),
    Paren(Box<Expr>),
    Tuple(Vec<Expr>),
    List {
        items: Vec<Expr>,
        rest: Option<Box<Expr>>,
    },
    Block {
        stmts: Vec<Stmt>,
        trailing_semi: bool,
    },
    Module {
        members: Vec<ModuleMember>,
    },
    Ascribe {
        expr: Box<Expr>,
        kind: AscribeKind,
        ty: TypeExpr,
    },
    Field {
        target: Box<Expr>,
        field: Ident,
    },
    MetaRead {
        target: Box<Expr>,
        path: Vec<Ident>,
    },
    ImplicitApp {
        target: Box<Expr>,
        args: Vec<ImplicitArg>,
    },
    App {
        callee: Box<Expr>,
        args: Vec<Expr>,
    },
    Unary {
        op: UnaryOp,
        expr: Box<Expr>,
    },
    Binary {
        op: BinOp,
        lhs: Box<Expr>,
        rhs: Box<Expr>,
    },
    Range {
        inclusive: bool,
        start: Box<Expr>,
        end: Box<Expr>,
    },
    Is {
        expr: Box<Expr>,
        target: IsTarget,
    },
    Postfix {
        op: PostfixOp,
        expr: Box<Expr>,
    },
    Lambda {
        implicits: Vec<SigMember>,
        params: Vec<Pat>,
        ret: Option<TypeExpr>,
        body: Box<Expr>,
    },
    MultiLambda(Vec<Branch>),
    Case {
        scrutinee: Box<Expr>,
        branches: Vec<Branch>,
    },
    With {
        scrutinee: Box<Expr>,
        branches: Vec<Branch>,
    },
    If {
        cond: Box<Expr>,
        then_branch: Box<Expr>,
        else_branch: Option<Box<Expr>>,
    },
    For {
        pat: Pat,
        source: Box<Expr>,
        body: Box<Expr>,
    },
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Pat {
    pub kind: PatKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum PatKind {
    Wild,
    Bind(String),
    Int(i64),
    Float(f64),
    String(String),
    Atom(String),
    Unit,
    Ctor {
        path: Vec<Ident>,
        args: Vec<Pat>,
    },
    Typed {
        pat: Box<Pat>,
        ty: TypeExpr,
    },
    Tuple(Vec<Pat>),
    List {
        items: Vec<Pat>,
        rest: Option<Box<Pat>>,
    },
    Module(Vec<ModulePatField>),
    Range {
        inclusive: bool,
        start: Box<Expr>,
        end: Box<Expr>,
    },
    Or(Vec<Pat>),
    As {
        pat: Box<Pat>,
        name: Ident,
    },
    Error,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModulePatField {
    pub name: Ident,
    /// What the pattern calls it: `name`, except where `link` renames a top-level binding.
    pub bind: Ident,
    pub optional: bool,
    pub ty: Option<TypeExpr>,
    pub default: Option<FieldDefault>,
    pub span: Span,
}

/// `= 80` in `{ port: Int = 80 }`.
#[derive(Debug, Clone, PartialEq)]
pub struct FieldDefault {
    pub op: DefOp,
    pub op_span: Span,
    pub value: Expr,
}

impl ModulePatField {
    /// Whether the pattern also matches a module without this field.
    pub fn may_be_absent(&self) -> bool {
        self.optional || self.default.is_some()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeExpr {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeKind {
    Named {
        path: Vec<Ident>,
        args: Vec<TypeExpr>,
    },
    Var {
        name: String,
        args: Vec<TypeExpr>,
    },
    Atom(String),
    IntLit(i64),
    FloatLit(f64),
    StringLit(String),
    Unit,
    Tuple(Vec<TypeExpr>),
    Union(Vec<TypeExpr>),
    Inter(Vec<TypeExpr>),
    Diff(Box<TypeExpr>, Box<TypeExpr>),
    Fn {
        implicits: Vec<SigMember>,
        params: Vec<TypeExpr>,
        ret: Box<TypeExpr>,
    },
    Sig(Vec<SigMember>),
    Error,
}

impl TypeExpr {
    /// `T` for `Pure T`, which has the same values.
    pub fn behind_pure(&self) -> &TypeExpr {
        match &self.kind {
            TypeKind::Named { path, args } => match (&path[..], &args[..]) {
                ([id], [t]) if id.name == "Pure" => t.behind_pure(),
                _ => self,
            },
            _ => self,
        }
    }

    /// The types that it is written with.
    pub fn children(&self) -> Vec<&TypeExpr> {
        match &self.kind {
            TypeKind::Named { args, .. } | TypeKind::Var { args, .. } => args.iter().collect(),
            TypeKind::Tuple(xs) | TypeKind::Union(xs) | TypeKind::Inter(xs) => xs.iter().collect(),
            TypeKind::Diff(a, b) => vec![a, b],
            TypeKind::Fn { implicits, params, ret } => implicit_params(implicits).map(|(_, t)| t).chain(params).chain([&**ret]).collect(),
            TypeKind::Sig(members) => implicit_params(members).map(|(_, t)| t).collect(),
            TypeKind::Atom(_)
            | TypeKind::IntLit(_)
            | TypeKind::FloatLit(_)
            | TypeKind::StringLit(_)
            | TypeKind::Unit
            | TypeKind::Error => Vec::new(),
        }
    }

    /// Whether `name` or `'name` is in it, by itself: `T` in `List T`, but not in `T Int`.
    pub fn mentions(&self, name: &str) -> bool {
        let here = match &self.kind {
            TypeKind::Named { path, args } => args.is_empty() && matches!(&path[..], [id] if id.name == name),
            TypeKind::Var { name: v, args } => args.is_empty() && v == name,
            _ => false,
        };
        here || self.children().into_iter().any(|t| t.mentions(name))
    }

    /// Its variables, each once: `T` for `'T`.
    pub fn type_vars(&self) -> Vec<&str> {
        let mut found = match &self.kind {
            TypeKind::Var { name, .. } => vec![name.as_str()],
            _ => Vec::new(),
        };
        for v in self.children().into_iter().flat_map(|t| t.type_vars()) {
            if !found.contains(&v) {
                found.push(v);
            }
        }
        found
    }
}

/// The types in the payloads of constructors.
pub fn payloads<'a>(decls: impl IntoIterator<Item = &'a CtorDecl>) -> Vec<&'a TypeExpr> {
    let of = |p: &'a CtorParam| match p {
        CtorParam::Type(ty) | CtorParam::Named { ty, .. } => Some(ty),
        CtorParam::Untyped(_) => None,
    };
    decls.into_iter().flat_map(|d| &d.params).filter_map(of).collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct SigMember {
    pub attrs: Vec<Attr>,
    pub kind: SigMemberKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SigMemberKind {
    Value {
        name: Ident,
        optional: bool,
        ty: TypeExpr,
    },
    /// `Item :: Int`, or `Queue T :: List T`.
    TypeMember {
        name: Ident,
        params: Vec<TypeParam>,
        ty: TypeExpr,
    },
}

/// The names of implicit parameters (`S` in `.{S: Showable 'T}`), with their signatures.
pub fn implicit_params(implicits: &[SigMember]) -> impl Iterator<Item = (&Ident, &TypeExpr)> {
    implicits.iter().map(|m| match &m.kind {
        SigMemberKind::Value { name, ty, .. } | SigMemberKind::TypeMember { name, ty, .. } => (name, ty),
    })
}
