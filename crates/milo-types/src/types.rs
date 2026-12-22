//! Type representation for the Simple-sub style solver.

use crate::narrow::FilterOp;
use milo_syntax::Span;
use std::rc::Rc;

/// An inference variable. Its bounds live in the solver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VarId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Prim {
    Int,
    Float,
    /// Exactly `Int | Float`.
    Number,
    String,
    /// Every atom.
    Atom,
    Unit,
}

impl Prim {
    pub fn name(self) -> &'static str {
        match self {
            Prim::Int => "Int",
            Prim::Float => "Float",
            Prim::Number => "Number",
            Prim::String => "String",
            Prim::Atom => "Atom",
            Prim::Unit => "()",
        }
    }
}

/// A set of literals, only used in pattern sets (never the type of an expression).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Lit {
    /// The integers from the first to the second, both included.
    Ints(i64, i64),
    Str(Rc<str>),
    /// A `Float` by its bits.
    Float(u64),
}

impl Lit {
    /// The primitive that the literals belong to.
    pub fn base(&self) -> Prim {
        match self {
            Lit::Ints(..) => Prim::Int,
            Lit::Str(_) => Prim::String,
            Lit::Float(_) => Prim::Float,
        }
    }
}

#[derive(Debug)]
pub enum TyKind {
    Var(VarId),
    Prim(Prim),
    /// A singleton atom: `$timeout`.
    AtomLit(Rc<str>),
    /// Literals, in pattern sets.
    Lit(Lit),
    Any,
    Void,
    /// Not typed by the current slice: compatible with everything, both ways.
    Unknown,
    /// An n-ary function. `(Int, Int) -> Int` has two parameters.
    Fn(Vec<Ty>, Ty),
    Tuple(Vec<Ty>),
    /// A constructor type: the constructor's name and its payload types (`Some Int`).
    Ctor(Rc<str>, Vec<Ty>),
    /// A `::=` sum by name, with its type arguments (`Option Int`). It is the union of
    /// its constructors; the solver expands it when needed. So is a `::` type that contains
    /// itself (`Tree :: { kids: List Tree }`), which stands for its right side.
    Sum(Rc<str>, Vec<Ty>),
    Union(Vec<Ty>),
    Inter(Vec<Ty>),
    /// A type narrowed by patterns: `T \ P` and `T & P`. Kept only for types whose
    /// result isn't known yet (variables) or has no simpler form (`Any \ Int`).
    Filter(Ty, Rc<[FilterOp]>),
    /// An upper bound only: what passes the filters must be a `T`. See `narrow.rs`.
    When(Ty, Rc<[FilterOp]>),
    /// The type of a module, or a signature: `{ x: Int; port?: Int }`.
    Module(Record),
    /// The type of a generic member of a named signature, such as `map` in `Functor`: its
    /// skolems (by id) stand for any type, chosen at each use.
    Forall(Rc<[u32]>, Ty),
    /// A rigid type variable from a checked declaration (`id: 'A -> 'A`).
    Skolem(Rc<str>, u32),
    /// A placeholder in a constructor payload or sum template, replaced on use.
    Param(u32),
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: Rc<str>,
    /// `name?: T`.
    pub optional: bool,
    pub ty: Ty,
}

#[derive(Debug, Clone)]
pub struct Record {
    /// In the order they were written.
    pub fields: Vec<Field>,
    /// Whether a module of this type has no other fields. Module literals are exact. A type
    /// that someone wrote never is, since a module can have more than it says.
    pub exact: bool,
    /// Whether this comes from a written type, rather than from a module or a `.field`.
    pub declared: bool,
}

impl Record {
    pub fn get(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| &*f.name == name)
    }

    /// The same fields with other types.
    pub fn with_types(&self, mut f: impl FnMut(&Ty) -> Ty) -> Record {
        let fields = self.fields.iter().map(|x| Field { ty: f(&x.ty), ..x.clone() }).collect();
        Record { fields, ..*self }
    }
}

#[derive(Debug)]
pub struct TyNode {
    pub kind: TyKind,
    /// Where this type came from, for diagnostics. May be a dummy span.
    pub prov: Span,
}

pub type Ty = Rc<TyNode>;

pub fn mk(kind: TyKind, prov: Span) -> Ty {
    Rc::new(TyNode { kind, prov })
}

pub fn prim(p: Prim, prov: Span) -> Ty {
    mk(TyKind::Prim(p), prov)
}

pub fn unknown() -> Ty {
    mk(TyKind::Unknown, Span::dummy())
}

/// Variance of a sum's type parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Variance {
    Covariant,
    Contravariant,
    Invariant,
}

/// A constructor: `Some T` (owned by `Option`), or a standalone head like `Circle Float`.
#[derive(Debug, Clone)]
pub struct CtorInfo {
    pub name: Rc<str>,
    /// The sum this constructor belongs to, if it was declared with `::=`.
    pub owner: Option<Rc<str>>,
    /// How many `Param`s the payload templates use (the owner's parameters, or the
    /// head's own type variables).
    pub n_params: u32,
    /// Payload type templates.
    pub payload: Vec<Ty>,
}

/// A `::=` sum: `Option T ::= Some T | None`.
#[derive(Debug, Clone)]
pub struct SumInfo {
    pub name: Rc<str>,
    pub n_params: u32,
    pub variants: Vec<Rc<str>>,
    /// The template of a `::` type that contains itself. It has no variants of its own.
    pub body: Option<Ty>,
    pub variance: Vec<Variance>,
}

/// The types directly inside `t`, and whether each is an input of it (a parameter).
pub fn parts(t: &Ty) -> Vec<(&Ty, bool)> {
    match &t.kind {
        TyKind::Fn(ps, r) => ps.iter().map(|p| (p, true)).chain([(r, false)]).collect(),
        TyKind::Tuple(xs) | TyKind::Ctor(_, xs) | TyKind::Sum(_, xs) | TyKind::Union(xs) | TyKind::Inter(xs) => {
            xs.iter().map(|x| (x, false)).collect()
        }
        TyKind::Module(r) => r.fields.iter().map(|f| (&f.ty, false)).collect(),
        TyKind::Forall(_, b) | TyKind::Filter(b, _) | TyKind::When(b, _) => vec![(b, false)],
        TyKind::Var(_)
        | TyKind::Prim(_)
        | TyKind::AtomLit(_)
        | TyKind::Lit(_)
        | TyKind::Any
        | TyKind::Void
        | TyKind::Unknown
        | TyKind::Skolem(..)
        | TyKind::Param(_) => Vec::new(),
    }
}

/// `t` with each type directly inside it replaced. `f` is told whether it is an input.
/// A type with nothing inside comes back as it is. So does a filter: rebuilding one takes the
/// solver.
pub fn map_parts(t: &Ty, f: &mut dyn FnMut(&Ty, bool) -> Ty) -> Ty {
    let kind = match &t.kind {
        TyKind::Fn(ps, r) => TyKind::Fn(ps.iter().map(|p| f(p, true)).collect(), f(r, false)),
        TyKind::Tuple(xs) => TyKind::Tuple(xs.iter().map(|x| f(x, false)).collect()),
        TyKind::Ctor(c, xs) => TyKind::Ctor(c.clone(), xs.iter().map(|x| f(x, false)).collect()),
        TyKind::Sum(n, xs) => TyKind::Sum(n.clone(), xs.iter().map(|x| f(x, false)).collect()),
        TyKind::Union(xs) => TyKind::Union(xs.iter().map(|x| f(x, false)).collect()),
        TyKind::Inter(xs) => TyKind::Inter(xs.iter().map(|x| f(x, false)).collect()),
        TyKind::Module(r) => TyKind::Module(r.with_types(|x| f(x, false))),
        TyKind::Forall(ids, b) => TyKind::Forall(ids.clone(), f(b, false)),
        _ => return t.clone(),
    };
    mk(kind, t.prov)
}

/// Replaces `Param(i)` in a template with `args[i]`. A part with no parameter stays the same
/// node, so a recursive type expands to the same nodes each time.
pub fn subst(t: &Ty, args: &[Ty]) -> Ty {
    match &t.kind {
        TyKind::Param(i) => args.get(*i as usize).cloned().unwrap_or_else(unknown),
        _ if !has_param(t) => t.clone(),
        _ => map_parts(t, &mut |x, _| subst(x, args)),
    }
}

/// Replaces the skolems `ids` of a generic member's type by `with`, in the same order.
pub fn replace_skolems(t: &Ty, ids: &[u32], with: &[Ty]) -> Ty {
    match &t.kind {
        TyKind::Skolem(_, id) => match ids.iter().position(|i| i == id) {
            Some(i) => with[i].clone(),
            None => t.clone(),
        },
        _ => map_parts(t, &mut |x, _| replace_skolems(x, ids, with)),
    }
}

fn has_param(t: &Ty) -> bool {
    matches!(t.kind, TyKind::Param(_)) || parts(t).into_iter().any(|(x, _)| has_param(x))
}
