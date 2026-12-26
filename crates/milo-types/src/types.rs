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

#[derive(Debug, Clone)]
pub enum TyKind {
    Var(VarId),
    Prim(Prim),
    /// A singleton atom: `$timeout`.
    AtomLit(Rc<str>),
    /// Literals, in pattern sets.
    Lit(Lit),
    Any,
    /// `Pure Any`: every value that no effect can be reached through (see `pure.rs`).
    Pure,
    Void,
    /// Not typed by the current slice: compatible with everything, both ways.
    Unknown,
    /// An n-ary function. `(Int, Int) -> Int` has two parameters.
    Fn(Vec<Ty>, Ty),
    /// A value that takes implicit arguments first: `.{S: Showable 'T} -> 'T -> String`.
    Needs(Rc<[Need]>, Ty),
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
    /// The type of a module whose type members are hidden, such as a value of the signature
    /// `{ State: Type; state: State }`: the abstract types (by id) are some types that it chose.
    Exists(Rc<[u32]>, Ty),
    /// A type that only its module knows: the name of the member, its id, and its arguments.
    /// See `packages.rs`.
    Abstract(Rc<str>, u32, Vec<Ty>),
    /// A rigid type variable from a checked declaration (`id: 'A -> 'A`).
    Skolem(Rc<str>, u32),
    /// `'F 'A`: a type that isn't known yet, given these. The first is a variable (or a skolem)
    /// that can only be one `Family`. Read it through `Solver::unfold`, which knows if it is one by
    /// now. See `families.rs`.
    Applied(Ty, Vec<Ty>),
    /// A type that takes types, by its name: `List` or `Option`. An abstract one has its id too.
    /// It is only the first part of an `Applied`, and in the bounds of the variables that are.
    Family(Rc<str>, Option<u32>),
    /// A placeholder in a constructor payload or sum template, replaced on use.
    Param(u32),
}

/// An implicit parameter.
#[derive(Debug, Clone)]
pub struct Need {
    pub name: Rc<str>,
    pub ty: Ty,
    /// The signature as it was written, for messages: its name, and its arguments, each with
    /// whether values of it come out of the module (as with `'T` in `Default 'T`).
    pub written: Option<Written>,
    /// Which function has it because of something that it uses.
    pub from: Option<Rc<Forwarded>>,
}

#[derive(Debug, Clone)]
pub struct Written {
    pub name: Rc<str>,
    pub args: Vec<(Ty, bool)>,
}

/// An implicit parameter that inference added to a function.
#[derive(Debug)]
pub struct Forwarded {
    /// The function.
    pub by: Rc<str>,
    /// What needs it, and where.
    pub what: Rc<str>,
    pub at: Span,
    pub from: Option<Rc<Forwarded>>,
}

impl Need {
    /// The types in it, and whether each is an input of what needs it.
    fn parts(&self) -> impl Iterator<Item = (&Ty, bool)> {
        std::iter::once((&self.ty, true)).chain(self.written.iter().flat_map(|w| w.args.iter().map(|(t, input)| (t, *input))))
    }

    /// The same with other types, in the order of `parts`.
    pub fn map(&self, f: &mut dyn FnMut(&Ty, bool) -> Ty) -> Need {
        let ty = f(&self.ty, true);
        let written = self.written.as_ref().map(|w| Written {
            name: w.name.clone(),
            args: w.args.iter().map(|(t, input)| (f(t, *input), *input)).collect(),
        });
        Need { name: self.name.clone(), ty, written, from: self.from.clone() }
    }
}

/// `t` as something that takes these too, after what it takes already.
pub fn needing(t: Ty, more: Vec<Need>) -> Ty {
    if more.is_empty() {
        return t;
    }
    let (prov, holds) = (t.prov, t.holds.clone());
    match &t.kind {
        TyKind::Needs(before, r) => mk_holding(TyKind::Needs(before.iter().cloned().chain(more).collect(), r.clone()), prov, holds),
        _ => mk_holding(TyKind::Needs(more.into(), t), prov, holds),
    }
}

/// What `t` takes implicitly, and the rest of it.
pub fn split_needs(t: &Ty) -> (&[Need], &Ty) {
    match &t.kind {
        TyKind::Needs(ns, r) => (ns, r),
        _ => (&[], t),
    }
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: Rc<str>,
    /// `name?: T`.
    pub optional: bool,
    pub ty: Ty,
}

/// A type in a module: `Shape`, or `Queue T` with one parameter.
#[derive(Debug, Clone)]
pub struct TypeMember {
    pub name: Rc<str>,
    /// Its parameters, as the skolems (by id) that stand for them in `ty`.
    pub params: Rc<[u32]>,
    pub ty: Ty,
    /// Where it is declared.
    pub prov: Span,
}

impl TypeMember {
    pub fn apply(&self, args: &[Ty]) -> Ty {
        replace_skolems(&self.ty, &self.params, args)
    }

    /// The names of the parameters, as they were written.
    pub fn param_names(&self) -> Vec<String> {
        fn find(t: &Ty, id: u32) -> Option<String> {
            match &t.kind {
                TyKind::Skolem(n, i) if *i == id => Some(n.trim_start_matches('^').to_string()),
                _ => parts(t).into_iter().find_map(|(x, _)| find(x, id)),
            }
        }
        self.params.iter().enumerate().map(|(i, id)| find(&self.ty, *id).unwrap_or_else(|| param_letter(i))).collect()
    }
}

/// The name of a parameter that was never written: `A`, `B`, …
pub fn param_letter(i: usize) -> String {
    char::from(b'A' + (i % 26) as u8).to_string()
}

#[derive(Debug, Clone, Default)]
pub struct Record {
    /// In the order they were written.
    pub fields: Vec<Field>,
    pub types: Vec<TypeMember>,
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

    pub fn get_type(&self, name: &str) -> Option<&TypeMember> {
        self.types.iter().find(|t| &*t.name == name)
    }

    /// The same fields with other types.
    pub fn with_types(&self, mut f: impl FnMut(&Ty) -> Ty) -> Record {
        let fields = self.fields.iter().map(|x| Field { ty: f(&x.ty), ..x.clone() }).collect();
        Record { fields, types: self.types.clone(), ..*self }
    }

    /// `with_types` for a pattern set. A test can't see the types in a module.
    pub fn as_set(&self, f: impl FnMut(&Ty) -> Ty) -> Record {
        Record { types: Vec::new(), ..self.with_types(f) }
    }
}

#[derive(Debug)]
pub struct TyNode {
    pub kind: TyKind,
    /// Where this type came from, for diagnostics. May be a dummy span.
    pub prov: Span,
    /// Whether effects can be reached through a value of it, as far as `kind` doesn't say.
    pub holds: Holds,
    /// What there is somewhere in it.
    has: Has,
}

/// What a function carries with it. A type variable or an abstract type can have this too.
#[derive(Debug, Clone, Default)]
pub enum Holds {
    /// Nothing says, so it may carry effects.
    #[default]
    Unsaid,
    /// It is written that it carries none: `Pure (A -> B)`.
    Promised,
    /// It was inferred: no more than these.
    Only(Rc<[Capture]>),
}

/// Something from outside that a function uses.
#[derive(Debug, Clone)]
pub struct Capture {
    /// What the source calls it, or an empty text.
    pub name: Rc<str>,
    pub at: Span,
    pub ty: Ty,
    /// The effect, if this is the module that `name` is given for it.
    pub effect: Option<Rc<str>>,
}

pub type Ty = Rc<TyNode>;

/// What a type mentions, at any depth. Many walks look for one of these. They can skip a type
/// without it, which matters for more than speed: a node can be in many places, and a type that is
/// small in memory may be huge when each place is visited (`x * x`, where `x` is `y * y`, …).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Has(u8);

impl Has {
    pub const NOTHING: Has = Has(0);
    pub const VAR: Has = Has(1);
    pub const SKOLEM: Has = Has(2);
    pub const PARAM: Has = Has(4);
    pub const ABSTRACT: Has = Has(8);
    /// A variable, a skolem that isn't bound inside, a parameter or `?`.
    pub const OPEN: Has = Has(16);
    /// A function that captures something with a type that isn't closed.
    pub const HELD: Has = Has(32);
    /// Something that may carry effects, going by the type alone. What functions take and give
    /// doesn't count.
    const CARRIES: Has = Has(64);
    /// A type with a declaration, which may have a function in it.
    const NAMED: Has = Has(128);

    pub const fn or(self, other: Has) -> Has {
        Has(self.0 | other.0)
    }

    fn of(kind: &TyKind, holds: &Holds) -> Has {
        let has = Has::of_kind(kind);
        let bits = match (kind, holds) {
            (TyKind::Any | TyKind::Var(_) | TyKind::Inter(_), _) => Has::CARRIES.0,
            (TyKind::Fn(..) | TyKind::Needs(..) | TyKind::Skolem(..) | TyKind::Param(_) | TyKind::Abstract(..) | TyKind::Applied(..), Holds::Unsaid) => Has::CARRIES.0,
            (_, Holds::Only(cs)) if !cs.is_empty() => {
                let open = cs.iter().any(|c| c.ty.has(Has::HELD.or(Has::OPEN).or(Has::ABSTRACT)));
                Has::CARRIES.0 | if open { Has::HELD.0 } else { 0 }
            }
            (TyKind::Fn(..) | TyKind::Needs(..), _) => return Has(has.0 & !Has::CARRIES.0 & !Has::NAMED.0),
            (TyKind::Sum(n, _), _) if !matches!(&**n, "Bool" | "List" | "Option" | "Ordering" | "Range") => Has::NAMED.0,
            _ => 0,
        };
        Has(has.0 | bits)
    }

    fn of_kind(kind: &TyKind) -> Has {
        let own = match kind {
            TyKind::Var(_) => return Has::VAR.or(Has::OPEN),
            TyKind::Skolem(..) => return Has::SKOLEM.or(Has::OPEN),
            TyKind::Param(_) => return Has::PARAM.or(Has::OPEN),
            TyKind::Unknown => return Has::OPEN,
            TyKind::Abstract(..) => Has::ABSTRACT,
            _ => Has::NOTHING,
        };
        let mut has = own;
        each_part(kind, &mut |t| has = has.or(t.has));
        // The skolems that these bind don't count.
        let bound = |ids: &[u32], t: &Ty| ids.is_empty() && t.has(Has::OPEN) || is_open_without(t, ids);
        let open = match kind {
            TyKind::Forall(ids, b) => bound(ids, b),
            TyKind::Module(r) if !r.types.is_empty() => {
                r.fields.iter().any(|f| f.ty.has(Has::OPEN)) || r.types.iter().any(|m| bound(&m.params, &m.ty))
            }
            _ => return has,
        };
        if open { has.or(Has::OPEN) } else { Has(has.0 & !Has::OPEN.0) }
    }
}

/// Whether `t` is open for another reason than these skolems.
fn is_open_without(t: &Ty, ids: &[u32]) -> bool {
    if !t.has(Has::OPEN) {
        return false;
    }
    let with: Vec<Ty> = ids.iter().map(|_| mk(TyKind::Void, Span::dummy())).collect();
    replace_skolems(t, ids, &with).has(Has::OPEN)
}

impl TyNode {
    /// Whether a value of it certainly carries no effects. `None` if that depends on the types that
    /// it names.
    pub fn is_plain(&self) -> Option<bool> {
        match self.has(Has::CARRIES) {
            true => Some(false),
            false if self.has(Has::NAMED) => None,
            false => Some(true),
        }
    }

    /// Whether it mentions one of these.
    pub fn has(&self, what: Has) -> bool {
        self.has.0 & what.0 != 0
    }
}

/// Whether a member with this name is a type or a constructor.
pub fn is_type_name(name: &str) -> bool {
    name.starts_with(char::is_uppercase)
}

/// The fields and types of a module type, hidden types or not.
pub fn record(t: &Ty) -> Option<&Record> {
    match &t.kind {
        TyKind::Module(r) => Some(r),
        TyKind::Exists(_, b) => record(b),
        _ => None,
    }
}

pub fn mk(kind: TyKind, prov: Span) -> Ty {
    mk_holding(kind, prov, Holds::Unsaid)
}

pub fn mk_holding(kind: TyKind, prov: Span, holds: Holds) -> Ty {
    let has = Has::of(&kind, &holds);
    Rc::new(TyNode { kind, prov, holds, has })
}

/// `t`, as something that carries this.
pub fn holding(t: &Ty, holds: Holds) -> Ty {
    mk_holding(t.kind.clone(), t.prov, holds)
}

/// What `t` captures, if some of that isn't closed. The walks that `parts` is for don't see it:
/// it is only for purity.
pub fn captures(t: &Ty) -> &[Capture] {
    match &t.holds {
        Holds::Only(cs) if t.has(Has::HELD) => cs,
        _ => &[],
    }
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

fn each_part(kind: &TyKind, f: &mut dyn FnMut(&Ty)) {
    match kind {
        TyKind::Fn(ps, r) => {
            ps.iter().for_each(&mut *f);
            f(r);
        }
        TyKind::Needs(ns, t) => {
            ns.iter().flat_map(Need::parts).for_each(|(x, _)| f(x));
            f(t);
        }
        TyKind::Tuple(xs) | TyKind::Ctor(_, xs) | TyKind::Sum(_, xs) | TyKind::Union(xs) | TyKind::Inter(xs) | TyKind::Abstract(_, _, xs) => {
            xs.iter().for_each(f);
        }
        TyKind::Applied(h, xs) => {
            f(h);
            xs.iter().for_each(f);
        }
        TyKind::Module(r) => {
            r.fields.iter().for_each(|x| f(&x.ty));
            r.types.iter().for_each(|x| f(&x.ty));
        }
        TyKind::Exists(_, b) | TyKind::Forall(_, b) | TyKind::Filter(b, _) | TyKind::When(b, _) => f(b),
        _ => {}
    }
}

/// The types directly inside `t`, and whether each is an input of it (a parameter).
pub fn parts(t: &Ty) -> Vec<(&Ty, bool)> {
    match &t.kind {
        TyKind::Fn(ps, r) => ps.iter().map(|p| (p, true)).chain([(r, false)]).collect(),
        TyKind::Needs(ns, t) => ns.iter().flat_map(Need::parts).chain([(t, false)]).collect(),
        TyKind::Tuple(xs) | TyKind::Ctor(_, xs) | TyKind::Sum(_, xs) | TyKind::Union(xs) | TyKind::Inter(xs) => {
            xs.iter().map(|x| (x, false)).collect()
        }
        TyKind::Module(r) => r.fields.iter().map(|f| &f.ty).chain(r.types.iter().map(|t| &t.ty)).map(|t| (t, false)).collect(),
        TyKind::Abstract(_, _, xs) => xs.iter().map(|x| (x, false)).collect(),
        TyKind::Applied(h, xs) => std::iter::once(h).chain(xs).map(|x| (x, false)).collect(),
        TyKind::Exists(_, b) | TyKind::Forall(_, b) | TyKind::Filter(b, _) | TyKind::When(b, _) => vec![(b, false)],
        TyKind::Var(_)
        | TyKind::Prim(_)
        | TyKind::AtomLit(_)
        | TyKind::Lit(_)
        | TyKind::Any
        | TyKind::Pure
        | TyKind::Void
        | TyKind::Unknown
        | TyKind::Skolem(..)
        | TyKind::Family(..)
        | TyKind::Param(_) => Vec::new(),
    }
}

/// What `with` is where `t` was: pure, if that was written.
pub fn promised_like(t: &Ty, with: &Ty) -> Ty {
    if let Holds::Promised = t.holds { crate::pure::pure(with) } else { with.clone() }
}

/// `t` with each type directly inside it replaced, and what it captures after those. `f` is told
/// whether it is an input.
/// A type with nothing inside comes back as it is. So does a filter: rebuilding one takes the
/// solver.
pub fn map_parts(t: &Ty, f: &mut dyn FnMut(&Ty, bool) -> Ty) -> Ty {
    let kind = match &t.kind {
        TyKind::Fn(ps, r) => TyKind::Fn(ps.iter().map(|p| f(p, true)).collect(), f(r, false)),
        TyKind::Needs(ns, r) => TyKind::Needs(ns.iter().map(|n| n.map(f)).collect(), f(r, false)),
        TyKind::Tuple(xs) => TyKind::Tuple(xs.iter().map(|x| f(x, false)).collect()),
        TyKind::Ctor(c, xs) => TyKind::Ctor(c.clone(), xs.iter().map(|x| f(x, false)).collect()),
        TyKind::Sum(n, xs) => TyKind::Sum(n.clone(), xs.iter().map(|x| f(x, false)).collect()),
        TyKind::Union(xs) => TyKind::Union(xs.iter().map(|x| f(x, false)).collect()),
        TyKind::Inter(xs) => TyKind::Inter(xs.iter().map(|x| f(x, false)).collect()),
        TyKind::Module(r) => {
            let fields = r.with_types(|x| f(x, false));
            let types = r.types.iter().map(|t| TypeMember { ty: f(&t.ty, false), ..t.clone() }).collect();
            TyKind::Module(Record { types, ..fields })
        }
        TyKind::Abstract(n, id, xs) => TyKind::Abstract(n.clone(), *id, xs.iter().map(|x| f(x, false)).collect()),
        TyKind::Applied(h, xs) => TyKind::Applied(f(h, false), xs.iter().map(|x| f(x, false)).collect()),
        TyKind::Exists(ids, b) => TyKind::Exists(ids.clone(), f(b, false)),
        TyKind::Forall(ids, b) => TyKind::Forall(ids.clone(), f(b, false)),
        TyKind::Any | TyKind::Skolem(..) | TyKind::Prim(_) if !captures(t).is_empty() => t.kind.clone(),
        _ => return t.clone(),
    };
    let holds = match captures(t) {
        [] => t.holds.clone(),
        cs => Holds::Only(cs.iter().map(|c| Capture { ty: f(&c.ty, false), ..c.clone() }).collect()),
    };
    mk_holding(kind, t.prov, holds)
}

/// Replaces `Param(i)` in a template with `args[i]`. A part with no parameter stays the same
/// node, so a recursive type expands to the same nodes each time.
pub fn subst(t: &Ty, args: &[Ty]) -> Ty {
    match &t.kind {
        TyKind::Param(i) => args.get(*i as usize).map_or_else(unknown, |a| promised_like(t, a)),
        _ if !t.has(Has::PARAM) => t.clone(),
        _ => map_parts(t, &mut |x, _| subst(x, args)),
    }
}

/// Replaces the skolems `ids` of a generic member's type by `with`, in the same order.
pub fn replace_skolems(t: &Ty, ids: &[u32], with: &[Ty]) -> Ty {
    if ids.is_empty() || !t.has(Has::SKOLEM.or(Has::HELD)) {
        return t.clone();
    }
    match &t.kind {
        TyKind::Skolem(_, id) => match ids.iter().position(|i| i == id) {
            Some(i) => promised_like(t, &with[i]),
            None => t.clone(),
        },
        _ => map_parts(t, &mut |x, _| replace_skolems(x, ids, with)),
    }
}
