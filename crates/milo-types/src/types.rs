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
    Range,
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
            Prim::Range => "Range",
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
    /// its constructors; the solver expands it when needed.
    Sum(Rc<str>, Vec<Ty>),
    Union(Vec<Ty>),
    Inter(Vec<Ty>),
    /// A type narrowed by patterns: `T \ P` and `T & P`. Kept only for types whose
    /// result isn't known yet (variables) or has no simpler form (`Any \ Int`).
    Filter(Ty, Rc<[FilterOp]>),
    /// An upper bound only: what passes the filters must be a `T`. See `narrow.rs`.
    When(Ty, Rc<[FilterOp]>),
    /// A rigid type variable from a checked declaration (`id: 'A -> 'A`).
    Skolem(Rc<str>, u32),
    /// A placeholder in a constructor payload or sum template, replaced on use.
    Param(u32),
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
    pub variance: Vec<Variance>,
}

/// Replaces `Param(i)` in a template with `args[i]`.
pub fn subst(t: &Ty, args: &[Ty]) -> Ty {
    match &t.kind {
        TyKind::Param(i) => args.get(*i as usize).cloned().unwrap_or_else(unknown),
        TyKind::Fn(ps, r) => mk(
            TyKind::Fn(ps.iter().map(|p| subst(p, args)).collect(), subst(r, args)),
            t.prov,
        ),
        TyKind::Tuple(xs) => mk(TyKind::Tuple(xs.iter().map(|x| subst(x, args)).collect()), t.prov),
        TyKind::Ctor(c, xs) => mk(
            TyKind::Ctor(c.clone(), xs.iter().map(|x| subst(x, args)).collect()),
            t.prov,
        ),
        TyKind::Sum(n, xs) => mk(
            TyKind::Sum(n.clone(), xs.iter().map(|x| subst(x, args)).collect()),
            t.prov,
        ),
        TyKind::Union(xs) => mk(TyKind::Union(xs.iter().map(|x| subst(x, args)).collect()), t.prov),
        TyKind::Inter(xs) => mk(TyKind::Inter(xs.iter().map(|x| subst(x, args)).collect()), t.prov),
        _ => t.clone(),
    }
}

/// Whether `Param(i)` occurs in `t`, and in which positions.
pub fn param_polarity(t: &Ty, i: u32, positive: bool, pos: &mut bool, neg: &mut bool) {
    match &t.kind {
        TyKind::Param(j) if *j == i => {
            if positive {
                *pos = true
            } else {
                *neg = true
            }
        }
        TyKind::Fn(ps, r) => {
            for p in ps {
                param_polarity(p, i, !positive, pos, neg);
            }
            param_polarity(r, i, positive, pos, neg);
        }
        TyKind::Tuple(xs)
        | TyKind::Ctor(_, xs)
        | TyKind::Sum(_, xs)
        | TyKind::Union(xs)
        | TyKind::Inter(xs) => {
            for x in xs {
                param_polarity(x, i, positive, pos, neg);
            }
        }
        _ => {}
    }
}
