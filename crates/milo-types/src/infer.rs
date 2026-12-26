//! The inference walk over the AST (see DESIGN.md).

mod coverage;
mod expect;
mod failure;
mod implicits;
mod modules;
mod operators;
mod packages;
mod purity;
mod recursive;

use crate::compact::max_places;
use crate::narrow::*;
use crate::solve::*;
use crate::table::{Local, Noted, Owner};
use crate::types::*;
use crate::{interpolated, ExpectedType, Facts};
use coverage::{has_unknown, Match, Site};
use failure::{Failing, Loose};
use implicits::{leave_needs, needed_type, is_implicit, Implicits, Settling, Unmet};
use modules::{has_inferred_default, is_structural, unwrap_parens, Signature};
use packages::{applied, Pending, TypeReads};
use milo_syntax::ast::*;
use milo_syntax::{bound_idents, bound_names, closest_match, is_prelude, reads_of_def, reads_of_types, strongly_connected, Derived, Diagnostic, Names, Span, TOP};
use milo_syntax::hash::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Debug, Clone)]
pub enum Scheme {
    Mono(Ty),
    /// Generalized at `level`: variables above it are copied on each use.
    Poly {
        level: u32,
        ty: Ty,
        /// `ty` for its uses, without what they can't see (see `compact.rs`).
        compact: Ty,
    },
}

impl Scheme {
    /// A written type: there is nothing to leave out.
    fn declared(level: u32, ty: Ty) -> Scheme {
        Scheme::Poly { level, compact: ty.clone(), ty }
    }
}

/// How type variables (`'T`) in a type expression are read.
enum TvMode {
    /// Inference variables at this level, shared within one declaration.
    Flex(u32),
    /// Skolems: rigid variables for checking a declared type.
    Rigid,
    /// Constructor payload templates: named parameters and `'T` become `Param(i)`.
    Template,
}

struct TvCtx {
    mode: TvMode,
    vars: HashMap<String, Ty>,
    /// Template parameter names, in order (`Option T` has `["T"]`).
    params: Vec<String>,
    /// Names bound while expanding an alias.
    bound: HashMap<String, Ty>,
    /// Keep literal types exact (`5`, not `Int`), for pattern sets.
    literals: bool,
    /// Inside a named type, where each member of a signature has type variables of its own.
    named: bool,
    /// Read `'A | Err 'E` as a type is printed: `'A` is never an `Err`.
    printed: bool,
    /// The types of the signature being read, which its other members can mention.
    members: HashMap<String, TypeMember>,
}

impl TvCtx {
    fn flex(level: u32) -> Self {
        Self { mode: TvMode::Flex(level), vars: HashMap::default(), params: Vec::new(), bound: HashMap::default(), literals: false, named: false, printed: false, members: HashMap::default() }
    }
    fn printed(self) -> Self {
        Self { printed: true, ..self }
    }
    fn rigid() -> Self {
        Self { mode: TvMode::Rigid, vars: HashMap::default(), params: Vec::new(), bound: HashMap::default(), literals: false, named: false, printed: false, members: HashMap::default() }
    }
    fn template(params: Vec<String>) -> Self {
        Self { mode: TvMode::Template, vars: HashMap::default(), params, bound: HashMap::default(), literals: false, named: false, printed: false, members: HashMap::default() }
    }

    /// `t`, which has the rigid variables of this, with the ones of `open` for them.
    fn made_generic(&self, t: &Ty, open: &TvCtx) -> Ty {
        let of = |(name, v): (&String, &Ty)| match (&v.kind, open.vars.get(name)) {
            (TyKind::Skolem(_, id), Some(o)) => Some((*id, o.clone())),
            _ => None,
        };
        let (ids, with): (Vec<u32>, Vec<Ty>) = self.vars.iter().filter_map(of).unzip();
        replace_skolems(t, &ids, &with)
    }
}

/// Why a constraint is being checked, to word its diagnostic.
#[derive(Clone, Copy)]
enum Ctx<'a> {
    Plain,
    /// An argument of a call; the callee's name if it has one.
    Arg(Option<&'a str>, usize),
    Annotation(Span),
    Declaration(Span),
    IfCond,
    Guard,
    Logic(&'static str),
    Operator(&'static str, OpClass),
    Pattern,
    ListItem,
    Ctor(&'a str),
    /// A field of a module literal.
    Field(&'a str),
    /// The failure a `?` or `?!` sends out of a function with a declared result.
    Propagate(&'static str),
}

pub struct BindingInfo {
    pub name: String,
    pub span: Span,
    pub scheme: Scheme,
    /// The type to display. For a declared binding it has the names that the user wrote.
    pub shown: Ty,
}

/// A local definition: a value, or the clauses of a function.
struct Group<'a> {
    id: &'a Ident,
    clauses: Vec<(&'a Item, &'a Def)>,
    declared: Option<&'a TypeExpr>,
    /// Its type in the signature that the module literal around it is written for.
    given: Option<Ty>,
    /// The same, with the type variables that the signature has. Only if it takes implicit
    /// arguments, which the definition may not mention.
    taking: Option<Ty>,
}

/// What is written about the type of a definition somewhere else.
#[derive(Clone, Copy, Default)]
struct Declared<'a> {
    /// Its type if that is declared on its own (`f: Int -> Int`), for its uses.
    signature: Option<&'a Ty>,
    /// The same, to check the definition against.
    rigid: Option<&'a Ty>,
    /// Its type in the signature of the module literal around it. It is only used for what is
    /// known about parameters: the literal is checked as a whole.
    member: Option<&'a Ty>,
    /// The type variables of `rigid`.
    vars: Option<&'a TvCtx>,
}

/// Where `?` and `?!` go inside the function being checked.
struct FnExits {
    /// The function's result.
    ret: Ty,
    /// The function's declared result, if it has one.
    declared: Option<Span>,
    ret_used: bool,
    /// The result of each open block, innermost last, and whether an error reaches it.
    blocks: Vec<(Ty, bool)>,
}

/// What a condition says about names in each branch.
#[derive(Default)]
struct CondNames {
    then: Vec<(String, Ty)>,
    else_: Vec<(String, Ty)>,
}

pub struct Checker {
    pub s: Solver,
    /// What each piece of the text that `derive` made is for.
    derived: Vec<Derived>,
    scopes: Vec<HashMap<String, Scheme>>,
    globals: HashMap<String, Scheme>,
    aliases: HashMap<String, (Vec<String>, TypeExpr)>,
    /// What the parameters of `::` types take, for the ones with a parameter like
    /// `F: Type -> Type`.
    alias_kinds: HashMap<String, Vec<usize>>,
    /// The variables like `'F` that were given something that has no name to go by. That is reported.
    nameless: Vec<VarId>,
    /// Where the outermost alias being expanded is used.
    alias_use: Option<Span>,
    /// The aliases being expanded.
    rereading: Vec<String>,
    pub diags: Vec<Diagnostic>,
    pub top: Vec<BindingInfo>,
    fresh_names: u32,
    exits: Vec<FnExits>,
    /// The parameters of the functions being inferred.
    params: Vec<VarId>,
    /// The parameters of the lambdas in them.
    lambda_params: Vec<VarId>,
    /// Inferred defaults with a single value, like `False`: the field, where its type would go,
    /// and that type if it's clear.
    narrow_defaults: HashMap<Span, (String, Span, Option<Rc<str>>)>,
    /// Parameters that are known to be options before their function is inferred.
    options: HashSet<VarId>,
    /// The types written in patterns, as nodes of what `pat_ty` returns.
    written: Vec<Ty>,
    /// The types of module patterns, with the fields that have no written type.
    untested: Vec<(Ty, Vec<Rc<str>>)>,
    /// The same fields by where they are, which is also where the `Any` of a hidden one comes from.
    untested_names: HashMap<Span, String>,
    /// Matches to check once the current group of definitions is inferred.
    matches: Vec<Match>,
    /// The `?`s and loose statements of the current group.
    failing: Vec<Failing>,
    pub facts: Facts,
    /// The places that have a type, for the `TypeTable`.
    pub notes: Vec<(Span, Noted)>,
    pub owners: Vec<Owner>,
    pub locals: Vec<Local>,
    pub expected: Vec<ExpectedType>,
    /// How files write names.
    names: Names,
    /// The level of the function body being checked, which the types that it opens get.
    body_level: u32,
    /// What each path to a type names, by its span.
    paths: HashMap<Span, TypeMember>,
    /// The paths that name nothing, which is reported once.
    unknown_paths: HashSet<Span>,
    /// Whether the value being checked is the result of a function, as seen from outside.
    returning: bool,
    /// Types that are read from values with no type yet.
    pending: Vec<Pending>,
    /// Whether the declarations of types are being read, before any value.
    declaring: bool,
    type_reads: Rc<TypeReads>,
    /// What the function that a lambda goes to gives it, if that is known.
    hints: Vec<Vec<Ty>>,
    /// The type that is written for the module literal about to be inferred.
    wanted: Option<Ty>,
    /// The parameters that have a type because their function is declared. All that they can be gets
    /// to them once the function is checked against its declaration.
    declared_params: Vec<VarId>,
    /// What a declaration says about parameters, which their variables don't have.
    said: HashMap<VarId, Ty>,
    /// See `File::names_sequence`.
    names_sequence: bool,
    /// See `File::names_try`.
    names_try: bool,
    /// See `File::hides_types`.
    hides_types: bool,
    /// The type variables that the definitions around what is being inferred write.
    type_vars: HashMap<String, Ty>,
    /// For a type of a module literal, the ones that it can mention: `{ Item :: 'T }`.
    mentions: HashMap<String, Rc<HashMap<String, Ty>>>,
    implicits: Implicits,
    /// The functions being inferred, and the groups of definitions.
    frames: Vec<purity::Frame>,
    together: Vec<purity::Together>,
    /// Which definition of the innermost group is being inferred.
    defining: usize,
    /// What a function that captures nothing has.
    nothing: Rc<[Capture]>,
    /// The types of the runtime that the program has its own of.
    redeclared: HashSet<String>,
}

/// The types that every file has and that take arguments in `ty_of`, with how many.
const BUILTIN_TYPES: &[(&str, usize)] = &[
    ("Int", 0),
    ("I64", 0),
    ("Float", 0),
    ("F64", 0),
    ("Number", 0),
    ("String", 0),
    ("Atom", 0),
    ("Range", 0),
    ("Any", 0),
    ("Void", 0),
    ("Pure", 1),
    ("Nullable", 1),
    ("Fallible", 2),
    ("Status", 1),
    ("Result", 2),
    ("ControlFlow", 2),
];

/// Prelude names that exist in `docs/` but not in the checker: signatures (M4, M5), and the
/// kind `Type`.
const PLANNED_TYPES: &[&str] = &[
    "Files", "Logs", "Type",
];

const DUMMY: Span = Span::dummy();

impl Checker {
    pub fn new() -> Self {
        let mut c = Self {
            s: Solver::new(),
            scopes: Vec::new(),
            globals: HashMap::default(),
            aliases: HashMap::default(),
            alias_kinds: HashMap::default(),
            nameless: Vec::new(),
            alias_use: None,
            rereading: Vec::new(),
            diags: Vec::new(),
            top: Vec::new(),
            fresh_names: 0,
            exits: Vec::new(),
            params: Vec::new(),
            lambda_params: Vec::new(),
            narrow_defaults: HashMap::default(),
            options: HashSet::default(),
            written: Vec::new(),
            untested: Vec::new(),
            untested_names: HashMap::default(),
            matches: Vec::new(),
            failing: Vec::new(),
            facts: Facts::default(),
            notes: Vec::new(),
            owners: Vec::new(),
            locals: Vec::new(),
            expected: Vec::new(),
            names: Names::default(),
            derived: Vec::new(),
            body_level: 0,
            paths: HashMap::default(),
            unknown_paths: HashSet::default(),
            returning: false,
            pending: Vec::new(),
            declaring: false,
            type_reads: Rc::default(),
            hints: Vec::new(),
            wanted: None,
            declared_params: Vec::new(),
            said: HashMap::default(),
            names_sequence: false,
            names_try: false,
            hides_types: false,
            type_vars: HashMap::default(),
            mentions: HashMap::default(),
            implicits: Implicits::default(),
            frames: Vec::new(),
            together: Vec::new(),
            defining: 0,
            nothing: Rc::from([]),
            redeclared: HashSet::default(),
        };
        c.register_prelude();
        c
    }

    // ---- Declarations of types and constructors ----------------------------------------

    fn add_sum(&mut self, name: &str, params: &[&str], variants: Vec<(&str, Vec<Ty>)>) {
        let n_params = params.len() as u32;
        let mut names = Vec::new();
        for (c, payload) in variants {
            let c: Rc<str> = Rc::from(c);
            names.push(c.clone());
            self.s.ctors.insert(c.clone(), CtorInfo { name: c, owner: Some(Rc::from(name)), n_params, payload });
        }
        let info = SumInfo { name: Rc::from(name), n_params, variants: names, body: None, variance: Vec::new() };
        self.s.sums.insert(Rc::from(name), info);
    }

    fn add_head(&mut self, name: &str, n_params: u32, payload: Vec<Ty>) {
        let c: Rc<str> = Rc::from(name);
        self.s.ctors.insert(c.clone(), CtorInfo { name: c, owner: None, n_params, payload });
    }

    fn register_prelude(&mut self) {
        let p = |i| mk(TyKind::Param(i), DUMMY);
        self.add_sum("Bool", &[], vec![("True", vec![]), ("False", vec![])]);
        self.add_sum(
            "List",
            &["T"],
            vec![("Nil", vec![]), ("Cons", vec![p(0), mk(TyKind::Sum(Rc::from("List"), vec![p(0)]), DUMMY)])],
        );
        self.add_sum("Option", &["T"], vec![("Some", vec![p(0)]), ("None", vec![])]);
        self.add_sum("Ordering", &[], vec![("Less", vec![]), ("Equal", vec![]), ("Greater", vec![])]);
        self.add_head("Ok", 1, vec![p(0)]);
        self.add_head("Err", 1, vec![p(0)]);
        self.add_head("Continue", 1, vec![p(0)]);
        self.add_head("Break", 1, vec![p(0)]);
        // `Range :: { first: Int; last: Int }`, which keeps its name.
        let field = |name: &str| Field { name: Rc::from(name), optional: false, ty: prim(Prim::Int, DUMMY) };
        let fields = vec![field("first"), field("last")];
        let body = mk(TyKind::Module(Record { fields, exact: false, declared: true, ..Record::default() }), DUMMY);
        let range = Rc::from("Range");
        let info = SumInfo { name: Rc::clone(&range), n_params: 0, variants: vec![], body: Some(body), variance: vec![] };
        self.s.sums.insert(range, info);
        self.s.set_variances();
    }

    fn register_types(&mut self, items: &[Item]) {
        // Aliases first, so constructor payloads can mention them.
        for item in items {
            if let ItemKind::TypeDef { params, .. } | ItemKind::QuickEnum { params, .. } = &item.kind {
                self.reject_repeated(params);
            }
            if let ItemKind::TypeDef { name, params, body } = &item.kind {
                let ps = params.iter().map(|p| p.name.name.clone()).collect();
                let kinds: Vec<usize> = params.iter().map(|p| self.param_arity(p)).collect();
                if kinds.iter().any(|k| *k > 0) {
                    self.alias_kinds.insert(name.name.clone(), kinds);
                }
                self.aliases.insert(name.name.clone(), (ps, body.clone()));
            }
        }
        // Sum names next, so payloads can refer to any sum (including themselves).
        for item in items {
            if let ItemKind::QuickEnum { name, params, .. } = &item.kind {
                if matches!(name.name.as_str(), "Bool" | "List" | "Option" | "Ordering") {
                    continue;
                }
                let n: Rc<str> = Rc::from(name.name.as_str());
                self.s.sums.insert(
                    n.clone(),
                    SumInfo { name: n, n_params: params.len() as u32, variants: Vec::new(), body: None, variance: Vec::new() },
                );
            }
        }
        let recursive = self.find_recursive(items);
        for item in items {
            match &item.kind {
                ItemKind::QuickEnum { name, params, variants } => {
                    if matches!(name.name.as_str(), "Bool" | "List" | "Option" | "Ordering") {
                        continue;
                    }
                    let pnames: Vec<String> = params.iter().map(|p| p.name.name.clone()).collect();
                    let mut vs: Vec<(String, Vec<Ty>)> = Vec::new();
                    let mut constructors: HashMap<String, TypeMember> = HashMap::default();
                    for p in params {
                        let arity = self.param_arity(p);
                        if arity > 0 {
                            self.diags.push(
                                Diagnostic::error("$unsupportedKind", "a `::=` type can't have a parameter that takes types yet", p.span)
                                    .with_label("this takes types")
                                    .with_help("take the whole type instead: `T` for `F Int`"),
                            );
                            constructors.insert(p.name.name.clone(), self.unknown_constructor(&p.name, arity));
                        }
                    }
                    for v in variants {
                        let mut cx = TvCtx::template(pnames.clone());
                        cx.members = constructors.clone();
                        let payload = self.ctor_payload(v, &mut cx);
                        vs.push((v.name.name.clone(), payload));
                    }
                    let refs: Vec<&str> = pnames.iter().map(String::as_str).collect();
                    let variants = vs.iter().map(|(n, p)| (n.as_str(), p.clone())).collect();
                    self.add_sum(&name.name, &refs, variants);
                }
                ItemKind::CtorHead(decl) => {
                    let mut cx = TvCtx::template(Vec::new());
                    let payload = self.ctor_payload(decl, &mut cx);
                    let n = cx.vars.len() as u32;
                    self.add_head(&decl.name.name, n, payload);
                }
                _ => {}
            }
        }
        self.read_recursive(&recursive);
        self.s.set_variances();
    }

    fn ctor_payload(&mut self, decl: &CtorDecl, cx: &mut TvCtx) -> Vec<Ty> {
        decl.params
            .iter()
            .map(|p| match p {
                CtorParam::Type(t) | CtorParam::Named { ty: t, .. } => self.ty_of(t, cx),
                CtorParam::Untyped(id) => {
                    let key = format!("untyped:{}", id.name);
                    self.template_var(&key, cx, id.span)
                }
            })
            .collect()
    }

    fn template_var(&mut self, key: &str, cx: &mut TvCtx, span: Span) -> Ty {
        if let Some(t) = cx.vars.get(key) {
            return t.clone();
        }
        let i = (cx.params.len() + cx.vars.len()) as u32;
        let t = mk(TyKind::Param(i), span);
        cx.vars.insert(key.to_string(), t.clone());
        t
    }

    // ---- Type expressions -----------------------------------------------------------

    /// The type variable that is written as `name`, which takes `takes` types where it is written.
    fn written_family(&mut self, name: &str, takes: usize, cx: &mut TvCtx, sp: Span) -> Ty {
        let key = |n: usize| if n == 0 { name.to_string() } else { format!("{name}/{n}") };
        let template = matches!(cx.mode, TvMode::Template);
        let known = |k: &String| if template { cx.vars.contains_key(&format!("var:{k}")) } else { cx.vars.contains_key(k) };
        if let Some(n) = (0..4).find(|n| *n != takes && known(&key(*n))) {
            let what = |n: usize| match n {
                0 => "nothing".to_string(),
                1 => "1 type".to_string(),
                n => format!("{n} types"),
            };
            let d = Diagnostic::error("$arityMismatch", format!("`'{name}` takes {} here, and {} elsewhere", what(takes), what(n)), sp)
                .with_label(format!("takes {}", what(takes)))
                .with_help("a type variable always takes the same number of types");
            self.push_once(d);
            return unknown();
        }
        self.written_var(&key(takes), cx, sp)
    }

    /// The type variable that is written as `name`.
    fn written_var(&mut self, name: &str, cx: &mut TvCtx, sp: Span) -> Ty {
        if let TvMode::Template = cx.mode {
            return self.template_var(&format!("var:{name}"), cx, sp);
        }
        if let Some(t) = cx.vars.get(name) {
            return t.clone();
        }
        let t = match cx.mode {
            TvMode::Flex(level) => self.s.fresh(level, sp),
            _ => self.s.skolem(name.split('/').next().unwrap_or(name), sp),
        };
        cx.vars.insert(name.to_string(), t.clone());
        t
    }

    fn ty_of(&mut self, te: &TypeExpr, cx: &mut TvCtx) -> Ty {
        let sp = te.span;
        match &te.kind {
            TypeKind::Named { path, args } => {
                if path.len() != 1 {
                    if let Some(t) = needed_type(path, args, cx) {
                        // A pattern is looked at again when its names are out of scope.
                        let m = TypeMember { name: Rc::from(path[1].name.as_str()), params: Rc::from([]), ty: t.clone(), prov: sp };
                        self.paths.insert(milo_syntax::path_span(path), m);
                        return t;
                    }
                    let targs: Vec<Ty> = args.iter().map(|a| self.ty_of(a, cx)).collect();
                    if self.declaring {
                        return self.pending_type(path, targs, sp);
                    }
                    let Some(m) = self.type_member(path, false) else { return unknown() };
                    if m.params.len() != targs.len() {
                        let shown: Vec<&str> = path.iter().map(|id| id.name.as_str()).collect();
                        return self.wrong_type_args(&shown.join("."), m.params.len(), targs.len(), sp);
                    }
                    return m.apply(&targs);
                }
                let name = path[0].name.as_str();
                if let Some(m) = cx.members.get(name).cloned() {
                    let targs: Vec<Ty> = args.iter().map(|a| self.ty_of(a, cx)).collect();
                    if m.params.len() != targs.len() {
                        return self.wrong_type_args(name, m.params.len(), targs.len(), sp);
                    }
                    return m.apply(&targs);
                }
                if args.is_empty() {
                    if let Some(t) = cx.bound.get(name) {
                        return t.clone();
                    }
                    if let TvMode::Template = cx.mode {
                        if let Some(i) = cx.params.iter().position(|p| p == name) {
                            return mk(TyKind::Param(i as u32), sp);
                        }
                    }
                }
                if cx.bound.contains_key(name) {
                    return self.not_a_constructor(name, args.len(), sp);
                }
                let planned = PLANNED_TYPES.contains(&name)
                    && !self.s.sums.contains_key(name)
                    && !self.s.ctors.contains_key(name)
                    && !self.aliases.contains_key(name);
                if planned {
                    return unknown();
                }
                if self.alias_kinds.contains_key(name) {
                    return self.with_constructors(name, args, cx, sp);
                }
                let targs: Vec<Ty> = args.iter().map(|a| self.ty_of(a, cx)).collect();
                let none = || mk(TyKind::Ctor(Rc::from("None"), vec![]), sp);
                let err = |e: Ty| mk(TyKind::Ctor(Rc::from("Err"), vec![e]), sp);
                match (name, targs.len()) {
                    ("Int" | "I64", 0) => prim(Prim::Int, sp),
                    ("Float" | "F64", 0) => prim(Prim::Float, sp),
                    ("Number", 0) => prim(Prim::Number, sp),
                    ("String", 0) => prim(Prim::String, sp),
                    ("Atom", 0) => prim(Prim::Atom, sp),
                    ("Any", 0) => mk(TyKind::Any, sp),
                    ("Void", 0) => mk(TyKind::Void, sp),
                    ("Pure", 1) if !self.aliases.contains_key(name) => self.s.pure(&targs[0]),
                    ("Nullable", 1) => mk(TyKind::Union(vec![targs[0].clone(), none()]), sp),
                    ("Fallible", 2) => {
                        self.require_non_error(&targs[0], sp);
                        mk(TyKind::Union(vec![targs[0].clone(), err(targs[1].clone())]), sp)
                    }
                    ("Status", 1) => mk(TyKind::Union(vec![prim(Prim::Unit, sp), err(targs[0].clone())]), sp),
                    ("Result", 2) => mk(
                        TyKind::Union(vec![mk(TyKind::Ctor(Rc::from("Ok"), vec![targs[0].clone()]), sp), err(targs[1].clone())]),
                        sp,
                    ),
                    ("ControlFlow", 2) => {
                        let flow = |c: &str, t: &Ty| mk(TyKind::Ctor(Rc::from(c), vec![t.clone()]), sp);
                        mk(TyKind::Union(vec![flow("Continue", &targs[1]), flow("Break", &targs[0])]), sp)
                    }
                    _ => {
                        // The literals in a pattern are exact, but a named type only has their
                        // primitive (`Int` for `5`), so the pattern reads it again.
                        let exact = cx.literals
                            && self.s.is_alias(name)
                            && !self.rereading.iter().any(|n| n == name)
                            && self.has_literals(name);
                        if let Some(sum) = self.s.sums.get(name).filter(|_| !exact) {
                            if sum.n_params as usize == targs.len() {
                                return mk(TyKind::Sum(sum.name.clone(), targs), sp);
                            }
                            let takes = sum.n_params as usize;
                            return self.wrong_type_args(name, takes, targs.len(), sp);
                        }
                        if let Some(c) = self.s.ctors.get(name) {
                            if c.payload.len() == targs.len() {
                                return mk(TyKind::Ctor(c.name.clone(), targs), sp);
                            }
                            let takes = c.payload.len();
                            return self.wrong_type_args(name, takes, targs.len(), sp);
                        }
                        if let Some((params, body)) = self.aliases.get(name).cloned() {
                            // `Stack :: List`
                            let takes = if params.is_empty() { self.constructor_arity(&body, cx).unwrap_or(0) } else { 0 };
                            if takes > 0 {
                                if takes != targs.len() {
                                    return self.wrong_type_args(name, takes, targs.len(), sp);
                                }
                                let (names, body) = applied(&body, targs.len());
                                return self.expand_alias(name, &body, names.into_iter().zip(targs).collect(), HashMap::default(), cx, sp);
                            }
                            if params.len() != targs.len() {
                                return self.wrong_type_args(name, params.len(), targs.len(), sp);
                            }
                            return self.expand_alias(name, &body, params.into_iter().zip(targs).collect(), HashMap::default(), cx, sp);
                        }
                        if let Some((_, takes)) = BUILTIN_TYPES.iter().find(|(n, _)| *n == name) {
                            return self.wrong_type_args(name, *takes, targs.len(), sp);
                        }
                        self.unknown_type(name, path[0].span)
                    }
                }
            }
            TypeKind::Var { name, args } => {
                let head = self.written_family(name, args.len(), cx, sp);
                if args.is_empty() || matches!(head.kind, TyKind::Unknown) {
                    return head;
                }
                let args = args.iter().map(|a| self.ty_of(a, cx)).collect();
                mk(TyKind::Applied(head, args), sp)
            }
            TypeKind::Atom(a) => mk(TyKind::AtomLit(Rc::from(a.as_str())), sp),
            TypeKind::IntLit(n) if cx.literals => mk(TyKind::Lit(Lit::Ints(*n, *n)), sp),
            TypeKind::FloatLit(x) if cx.literals => mk(TyKind::Lit(Lit::Float(x.to_bits())), sp),
            TypeKind::StringLit(s) if cx.literals => mk(TyKind::Lit(Lit::Str(Rc::from(s.as_str()))), sp),
            TypeKind::IntLit(_) => prim(Prim::Int, sp),
            TypeKind::FloatLit(_) => prim(Prim::Float, sp),
            TypeKind::StringLit(_) => prim(Prim::String, sp),
            TypeKind::Unit => prim(Prim::Unit, sp),
            TypeKind::Tuple(xs) => {
                let xs = xs.iter().map(|x| self.ty_of(x, cx)).collect();
                mk(TyKind::Tuple(xs), sp)
            }
            TypeKind::Union(xs) => {
                let written: Vec<Ty> = xs.iter().map(|x| self.ty_of(x, cx)).collect();
                let mut xs = Vec::new();
                flatten_written(&written, true, &mut xs);
                if cx.printed && xs.iter().any(is_err) {
                    for x in xs.iter().filter(|x| matches!(x.kind, TyKind::Var(_) | TyKind::Skolem(..))) {
                        self.require_non_error(x, sp);
                    }
                }
                mk(TyKind::Union(xs), sp)
            }
            TypeKind::Inter(xs) => {
                let xs: Vec<Ty> = xs.iter().map(|x| self.ty_of(x, cx)).collect();
                if xs.iter().any(|x| self.s.is_module(x)) {
                    return self.intersect_signatures(xs, sp);
                }
                let open: Vec<&Ty> = xs.iter().filter(|x| is_open(x) || matches!(x.kind, TyKind::Fn(..))).collect();
                match open[..] {
                    // `(Int | String) & Number` is `Int`; `'T & Number` narrows `'T`.
                    [] => xs[1..].iter().fold(xs[0].clone(), |t, x| self.s.within(&t, x)),
                    [v] if matches!(v.kind, TyKind::Var(_) | TyKind::Skolem(..)) => {
                        let v = v.clone();
                        xs.iter().filter(|x| !Rc::ptr_eq(x, &v)).fold(v.clone(), |t, x| self.s.within(&t, x))
                    }
                    _ => mk(TyKind::Inter(xs), sp),
                }
            }
            TypeKind::Fn { implicits, params, ret } => {
                let needs = self.needs_of(implicits, cx);
                self.implicits.taken_as_argument |= !needs.is_empty();
                let ps: Vec<Ty> = params.iter().map(|x| self.ty_of(x, cx)).collect();
                let r = self.ty_of(ret, cx);
                leave_needs(&needs, cx);
                // `.{S: Showable 'T} -> Showable (List 'T)` takes nothing else.
                needing(if ps.is_empty() { r } else { mk(TyKind::Fn(ps, r), sp) }, needs)
            }
            TypeKind::Diff(a, b) => {
                let a = self.ty_of(a, cx);
                let literals = std::mem::replace(&mut cx.literals, true);
                let b = self.ty_of(b, cx);
                cx.literals = literals;
                // A difference with a variable on the right isn't a set we can test for.
                if is_open(&b) || matches!(cx.mode, TvMode::Template) && is_open(&a) {
                    return unknown();
                }
                let b = as_pattern(&b, true);
                // `Int \ 0` is still an `Int`: a literal has no type of its own.
                self.s.without(&a, &if literals { b } else { self.s.coarsen(&b, false) })
            }
            TypeKind::Sig(members) => self.sig_type(members, cx, sp),
            TypeKind::Error => unknown(),
        }
    }

    /// A type name that nothing defines. Without this, a typo in an annotation would turn
    /// checking off.
    fn unknown_type(&mut self, name: &str, span: Span) -> Ty {
        if self.diags.iter().any(|d| d.span == span && d.code == "$unknownType") {
            return unknown();
        }
        let mut names: Vec<&str> = BUILTIN_TYPES.iter().map(|(n, _)| *n).collect();
        names.extend(self.s.sums.keys().map(|n| &**n));
        names.extend(self.s.ctors.keys().map(|n| &**n));
        names.extend(self.aliases.keys().map(String::as_str));
        names.sort_unstable();
        let mut d = Diagnostic::error("$unknownType", format!("unknown type `{name}`"), span)
            .with_label("not found in this scope");
        if let Some(best) = self.names.suggest(name, span, names).map(str::to_string) {
            d = d.with_suggestion(span, best.clone(), format!("did you mean `{best}`?"));
        }
        self.diags.push(d);
        unknown()
    }

    /// What the `::` type `name` stands for, with these parameters.
    fn expand_alias(
        &mut self,
        name: &str,
        body: &TypeExpr,
        bound: HashMap<String, Ty>,
        constructors: HashMap<String, TypeMember>,
        cx: &mut TvCtx,
        sp: Span,
    ) -> Ty {
        let outermost = self.alias_use.is_none();
        self.alias_use.get_or_insert(sp);
        let saved = std::mem::replace(&mut cx.bound, bound);
        let named = std::mem::replace(&mut cx.named, true);
        let members = std::mem::replace(&mut cx.members, constructors);
        self.rereading.push(name.to_string());
        let t = match self.mentions.get(name).cloned() {
            Some(vars) => {
                let own = std::mem::replace(&mut cx.vars, (*vars).clone());
                let t = self.ty_of(body, cx);
                cx.vars = own;
                t
            }
            None => self.ty_of(body, cx),
        };
        self.rereading.pop();
        cx.members = members;
        cx.named = named;
        cx.bound = saved;
        if outermost {
            self.alias_use = None;
        }
        t
    }

    fn wrong_type_args(&mut self, name: &str, takes: usize, found: usize, span: Span) -> Ty {
        if self.diags.iter().any(|d| d.span == span && d.code == "$arityMismatch") {
            return unknown();
        }
        let plural = if takes == 1 { "argument" } else { "arguments" };
        let mut d = Diagnostic::error("$arityMismatch", format!("the type `{name}` takes {takes} {plural}, found {found}"), span)
            .with_label(format!("expected {takes} type {plural}"));
        if takes > 0 && found == 0 {
            let holes: Vec<String> = (0..takes).map(|i| format!("'{}", char::from(b'A' + (i % 26) as u8))).collect();
            let any = format!("`{name} {}`", holes.join(" "));
            d = d.with_help(match takes {
                1 => format!("say what is inside, as in `{name} Int`, or accept any type with {any}"),
                _ => format!("write all of them; {any} accepts any types"),
            });
        }
        self.diags.push(d);
        unknown()
    }

    /// Reports unknown names in type definitions, used or not.
    fn check_type_definitions(&mut self, items: &[Item]) {
        for item in items {
            let ItemKind::TypeDef { params, body, .. } = &item.kind else { continue };
            let mut cx = TvCtx::flex(self.s.level);
            let start = self.diags.len();
            for p in params {
                match self.param_arity(p) {
                    0 => drop(cx.bound.insert(p.name.name.clone(), unknown())),
                    n => drop(cx.members.insert(p.name.name.clone(), self.unknown_constructor(&p.name, n))),
                }
            }
            // `Stack :: List`
            if params.is_empty() && self.constructor_arity(body, &cx).is_some_and(|n| n > 0) {
                continue;
            }
            self.ty_of(body, &mut cx);
            // The rest depends on the arguments, and is reported where the type is used.
            let found = self.diags.split_off(start);
            let codes = [
                "$unknownType",
                "$arityMismatch",
                "$notAKind",
                "$optionalType",
                "$unsupportedKind",
                "$duplicateDefinition",
                "$cyclicType",
                "$notAModule",
                "$unboundName",
            ];
            for d in found.into_iter().filter(|d| codes.contains(&d.code.as_str())) {
                self.push_once(d);
            }
        }
    }

    // ---- Notes for the type table ---------------------------------------------------------

    fn note(&mut self, span: Span, t: &Ty) {
        self.notes.push((span, Noted::Inside { ty: t.clone(), owner: None, local: None }));
    }

    /// Lets the type of a local function name the variables of what was noted since `notes`
    /// and `locals`.
    fn name_local(&mut self, ty: &Ty, notes: usize, locals: usize) {
        let this = self.locals.len();
        for (_, n) in &mut self.notes[notes..] {
            if let Noted::Inside { local, .. } = n {
                local.get_or_insert(this);
            }
        }
        for inner in &mut self.locals[locals..] {
            inner.parent.get_or_insert(this);
        }
        self.locals.push(Local { ty: ty.clone(), parent: None });
    }

    /// A name shows the type of its definition, generic or not.
    fn note_name(&mut self, name: &str, span: Span, t: &Ty) {
        let noted = match self.scopes.iter().rev().find_map(|s| s.get(name)) {
            Some(Scheme::Mono(t) | Scheme::Poly { ty: t, .. }) => Noted::Inside { ty: t.clone(), owner: None, local: None },
            None if self.globals.contains_key(name) => Noted::Global(name.to_string()),
            // A builtin.
            None => Noted::Whole(t.clone()),
        };
        self.notes.push((span, noted));
    }

    // ---- Scopes ------------------------------------------------------------------------

    fn push(&mut self) {
        self.scopes.push(HashMap::default());
    }

    fn pop(&mut self) {
        self.scopes.pop();
    }

    fn bind(&mut self, name: &str, s: Scheme) {
        if let Some(scope) = self.scopes.last_mut() {
            scope.insert(name.to_string(), s);
        } else {
            self.globals.insert(name.to_string(), s);
        }
    }

    fn bind_all(&mut self, binds: Vec<(String, Ty)>) {
        for (n, t) in binds {
            let t = self.opened_as(&n, &t);
            self.bind(&n, Scheme::Mono(t));
        }
    }

    /// The scheme of a definition with the type `ty`, which was one level deeper.
    fn generalize(&mut self, name: &str, span: Span, ty: &Ty) -> Scheme {
        let level = self.s.level;
        if let Some(compact) = self.s.compact(ty, level) {
            return Scheme::Poly { level, ty: ty.clone(), compact };
        }
        let (what, fix) = match name.ends_with("~file") {
            true => ("this file".to_string(), "write the types of its definitions, or make the ones that others don't need `@private`".to_string()),
            false => (format!("`{name}`"), format!("write the type of `{name}`, or of a definition that it uses")),
        };
        let d = Diagnostic::error("$typeTooLarge", format!("the inferred type of {what} is too large"), span)
            .with_label(format!("it has more than {} parts, and each use would copy them", max_places(ty)))
            .with_note("this happens when each definition uses the one before more than once, and its type grows each time")
            .with_help(fix);
        self.diags.push(d);
        Scheme::Mono(unknown())
    }

    fn lookup(&mut self, name: &str, span: Span) -> Ty {
        let local = self.scopes.iter().enumerate().rev().find_map(|(i, s)| Some((i + 1, s.get(name)?.clone())));
        let (depth, found) = match local {
            Some((depth, s)) => (depth, Some(s)),
            None => (0, self.globals.get(name).cloned()),
        };
        let t = match found {
            Some(Scheme::Mono(t)) => {
                self.note_own_use(&t, name, span, depth);
                self.report_planned(&t, name, span);
                t
            }
            Some(Scheme::Poly { level, compact, .. }) => self.s.instantiate(&compact, level, self.s.level, span),
            None => self.builtin(name, span),
        };
        self.catch(name, span, &t, depth);
        t
    }

    fn builtin(&mut self, name: &str, span: Span) -> Ty {
        // These reach the world outside. The others do nothing but give a result.
        let from_unit = |to: Ty| mk(TyKind::Fn(vec![prim(Prim::Unit, span)], to), span);
        let pure = Holds::Only(self.nothing.clone());
        match name {
            "println" => self.printing("out", span),
            "eprintln" => self.printing("err", span),
            "show" => self.showing(prim(Prim::String, span), span),
            "~print_out" | "~print_err" => {
                let status = self.status_of_io(span);
                mk(TyKind::Fn(vec![prim(Prim::String, span)], status), span)
            }
            "~quoted" => mk_holding(TyKind::Fn(vec![prim(Prim::String, span)], prim(Prim::String, span)), span, pure),
            "~first_piece" => {
                let string = || prim(Prim::String, span);
                let cons = mk(TyKind::Ctor(Rc::from("Cons"), vec![string(), string()]), span);
                let gives = mk(TyKind::Union(vec![mk(TyKind::Ctor(Rc::from("Nil"), Vec::new()), span), cons]), span);
                mk_holding(TyKind::Fn(vec![string()], gives), span, pure)
            }
            "~hash_of" => {
                let takes = [Prim::Int, Prim::Float, Prim::String, Prim::Atom].map(|p| prim(p, span)).to_vec();
                mk_holding(TyKind::Fn(vec![mk(TyKind::Union(takes), span)], prim(Prim::Int, span)), span, pure)
            }
            "~stop" => holding(&Self::stopping(span), pure),
            "~next_line" => {
                let line = mk(TyKind::Sum(Rc::from("Option"), vec![prim(Prim::String, span)]), span);
                let failed = self.failed_io(span);
                from_unit(mk(TyKind::Union(vec![line, failed]), span))
            }
            "~given_args" => from_unit(mk(TyKind::Sum(Rc::from("List"), vec![prim(Prim::String, span)]), span)),
            "~time_now" | "~random_bits" => from_unit(prim(Prim::Int, span)),
            "panic" => {
                let need = self.effect_need("Panics", &[]);
                needing(holding(&Self::stopping(span), pure), need.into_iter().collect())
            }
            _ => unknown(),
        }
    }

    /// Whether `name` is a function of the runtime here that needs a module, or none if the
    /// runtime does it itself.
    fn is_builtin(&self, name: &str) -> bool {
        let is_bound = || self.globals.contains_key(name) || self.scopes.iter().any(|s| s.contains_key(name));
        matches!(name, "show" | "println" | "eprintln" | "panic") && !is_bound()
    }

    fn bool_ty(span: Span) -> Ty {
        mk(TyKind::Sum(Rc::from("Bool"), vec![]), span)
    }

    fn fresh(&mut self, span: Span) -> Ty {
        self.s.fresh(self.s.level, span)
    }

    // ---- Diagnostics -------------------------------------------------------------------

    /// Checks `found <: expected`, reporting a diagnostic at `span` if it fails.
    fn check(&mut self, found: &Ty, expected: &Ty, span: Span, ctx: Ctx<'_>) -> bool {
        let escaped = self.s.packages.escaped.len();
        let outcome = self.s.constrain(found, expected);
        if self.s.packages.escaped.len() > escaped {
            self.report_escaped(escaped, span);
            return false;
        }
        match outcome {
            Ok(()) => true,
            Err(m) => {
                self.report(found, expected, m, span, ctx);
                false
            }
        }
    }

    fn report(&mut self, found: &Ty, expected: &Ty, m: Mismatch, span: Span, ctx: Ctx<'_>) {
        if let MismatchKind::Arity { expected: e, found: f } = m.kind {
            let plural = |n: usize| if n == 1 { "argument" } else { "arguments" };
            let d = Diagnostic::error(
                "$arityMismatch",
                format!("this function takes {e} {} but {f} {} supplied", plural(e), if f == 1 { "was" } else { "were" }),
                span,
            )
            .with_label(format!("expected {e} {}, found {f}", plural(e)))
            .with_note("functions are n-ary and never curried: `f a b` is one call with two arguments");
            // `map hosts connect`, where `connect` has options.
            let options = match &m.found.kind {
                TyKind::Fn(ps, _) => ps.len() == f + 1 && f > 0 && ps.last().is_some_and(|p| self.takes_options(p)),
                _ => false,
            };
            self.diags.push(if options {
                d.with_help("only a call can leave out the options; to pass a function without them, write `f _`")
            } else {
                d
            });
            return;
        }
        if let MismatchKind::Impure(trail) = &m.kind {
            return self.report_impure(&m, trail, Some(expected), span, ctx);
        }
        if !matches!(m.kind, MismatchKind::Types) {
            let d = self.field_problem(found, &m, span);
            self.diags.push(d);
            return;
        }
        let outer_f = self.s.display(found, true);
        let outer_e = self.s.display(expected, false);
        let inner_f = self.s.display(&m.found, true);
        let inner_e = self.s.display(&m.expected, false);
        let (code, msg, label) = match ctx {
            Ctx::Operator(op, class) => {
                let wants = match class {
                    OpClass::Numeric => "numbers (`Int` or `Float`)",
                    OpClass::Concat => "two `String`s or two lists",
                };
                ("$typeMismatch", format!("`{op}` works on {wants}, not `{inner_f}`"), format!("this is `{inner_f}`"))
            }
            Ctx::IfCond => (
                "$typeMismatch",
                format!("`if` needs a `Bool` condition, found `{outer_f}`"),
                format!("expected `Bool`, found `{outer_f}`"),
            ),
            Ctx::Guard => (
                "$typeMismatch",
                format!("a guard must be a `Bool`, found `{outer_f}`"),
                format!("expected `Bool`, found `{outer_f}`"),
            ),
            Ctx::Logic(op) => (
                "$typeMismatch",
                format!("`{op}` needs `Bool` operands, found `{outer_f}`"),
                format!("expected `Bool`, found `{outer_f}`"),
            ),
            Ctx::Arg(Some(name), i) => (
                "$typeMismatch",
                format!("mismatched types in argument {} of `{name}`", i + 1),
                format!("expected `{outer_e}`, found `{outer_f}`"),
            ),
            Ctx::Arg(None, i) => (
                "$typeMismatch",
                format!("mismatched types in argument {}", i + 1),
                format!("expected `{outer_e}`, found `{outer_f}`"),
            ),
            Ctx::Ctor(name) => (
                "$typeMismatch",
                format!("mismatched types in the payload of `{name}`"),
                format!("expected `{outer_e}`, found `{outer_f}`"),
            ),
            Ctx::Field(name) => (
                "$typeMismatch",
                format!("mismatched types in the field `{name}`"),
                format!("expected `{outer_e}`, found `{outer_f}`"),
            ),
            Ctx::Pattern => (
                "$typeMismatch",
                format!("this pattern can't match a value of type `{outer_f}`"),
                format!("expected `{outer_e}`, found `{outer_f}`"),
            ),
            Ctx::ListItem => (
                "$typeMismatch",
                "list elements must share a type".to_string(),
                format!("expected `{outer_e}`, found `{outer_f}`"),
            ),
            Ctx::Propagate(op) => (
                "$typeMismatch",
                format!("`{op}` can return `{inner_f}` here, which the declared result type doesn't allow"),
                format!("this can fail with `{outer_f}`"),
            ),
            Ctx::Declaration(_) => (
                "$typeMismatch",
                "this definition doesn't match its declared type".to_string(),
                format!("expected `{outer_e}`, found `{outer_f}`"),
            ),
            Ctx::Plain | Ctx::Annotation(_) => (
                "$typeMismatch",
                "mismatched types".to_string(),
                format!("expected `{outer_e}`, found `{outer_f}`"),
            ),
        };
        let mut d = Diagnostic::error(code, msg, span).with_label(label);
        let non_error = failure::is_non_error(&self.s, &m.expected);
        let source = self.failure_source(&m.found, span);
        match ctx {
            Ctx::Annotation(s) if source.is_some() => {
                d = d
                    .with_secondary(source.expect("just checked"), format!("`{inner_f}` leaves the block here"))
                    .with_secondary(s, "expected because of this annotation")
                    .with_help("handle the failure, or add it to the declared result");
            }
            _ if non_error => {
                d = d.with_help("handle the failure first, or use `Result`, which can hold any type");
            }
            Ctx::Annotation(s) if s != span => d = d.with_secondary(s, "expected because of this annotation"),
            Ctx::Declaration(s) => d = d.with_secondary(s, "declared here"),
            Ctx::Operator(..) | Ctx::Arg(..) if is_failure(&m.found) => {
                d = d.with_help("unwrap it first: `?` passes the failure on, and `?? default` replaces it");
            }
            _ => {
                let p = m.expected.prov;
                if p != Span::dummy() && p != span && !matches!(ctx, Ctx::Operator(..)) {
                    d = d.with_secondary(p, format!("`{inner_e}` is expected because of this"));
                }
            }
        }
        if let Some((name, fix, ty)) = self.narrow_defaults.get(&m.expected.prov).filter(|_| m.expected.prov != Span::dummy()) {
            d = match ty {
                Some(ty) => d.with_suggestion(*fix, format!(": {ty} ="), format!("`{name}` has only the type of its default; give it a wider one")),
                None => d.with_help(format!("`{name}` has only the type of its default; give it a wider one, as in `{name}: {inner_e} | {inner_f} = {inner_e}`")),
            };
        }
        if non_error {
            d = d.with_note("this becomes the success part of a `Fallible`, which can't be an `Err`");
        } else if !matches!(ctx, Ctx::Operator(..) | Ctx::Propagate(_)) && (inner_f != outer_f || inner_e != outer_e) {
            let at = if m.path.is_empty() { String::new() } else { format!("in the field `{}`, ", m.path.join(".")) };
            d = d.with_note(format!("{at}`{inner_f}` is not {} `{inner_e}`", article(&inner_e)));
        }
        if let Some(note) = self.mismatch_note(&m.found, &m.expected).or_else(|| self.nameless_note(&m)) {
            d = d.with_note(note);
        }
        if let Some(name) = self.untested_names.get(&m.found.prov).filter(|_| matches!(m.found.kind, TyKind::Any)) {
            let writable = !is_open(&m.expected) && self.s.untestable(&m.expected).is_none();
            let ty = if writable { &inner_e } else { "Int" };
            let example = if writable { "" } else { "a type, such as " };
            d = d.with_help(format!("`{{ {name} }}` doesn't test what `{name}` is; {example}`{{ {name}: {ty} }}` takes only the modules where it fits"));
        }
        self.diags.push(d);
    }

    // ---- Files -------------------------------------------------------------------------

    pub fn check_file(&mut self, file: &File) {
        self.s.packages.used = file.hides_types;
        (self.names_sequence, self.names_try, self.hides_types) = (file.names_sequence, file.names_try, file.hides_types);
        self.names = file.names.clone();
        self.derived = file.derived.clone();
        self.type_reads = Rc::new(TypeReads::new(&file.items));
        self.declaring = true;
        self.register_types(&file.items);
        self.declaring = false;

        let mut decls: HashMap<String, &TypeExpr> = HashMap::default();
        for item in &file.items {
            if let ItemKind::Decl { name, ty } = &item.kind {
                decls.insert(name.name.clone(), ty);
                self.notes.push((name.span, Noted::Global(name.name.clone())));
            }
        }

        // Group consecutive clauses, as `milo-hir` does.
        let mut groups: Vec<(String, Vec<(&Item, &Def)>)> = Vec::new();
        for item in &file.items {
            let ItemKind::Def(def) = &item.kind else { continue };
            let id = match &def.lhs {
                DefLhs::Name(id) => id,
                DefLhs::Pat(_) => {
                    // No definition can have this name.
                    groups.push((String::new(), vec![(item, def)]));
                    continue;
                }
            };
            if !def.params.is_empty() {
                if let Some((n, cl)) = groups.last_mut() {
                    if *n == id.name && !cl[0].1.params.is_empty() {
                        cl.push((item, def));
                        continue;
                    }
                }
            }
            groups.push((id.name.clone(), vec![(item, def)]));
        }

        let mut index: HashMap<String, usize> = HashMap::default();
        for (i, (name, clauses)) in groups.iter().enumerate() {
            match &clauses[0].1.lhs {
                DefLhs::Pat(p) => index.extend(bound_names(p).into_iter().map(|n| (n, i))),
                _ => {
                    index.insert(name.clone(), i);
                }
            }
        }
        let deps: Vec<Vec<usize>> = groups
            .iter()
            .map(|(name, cl)| {
                let mut refs: Vec<String> = cl.iter().flat_map(|(_, d)| self.type_reads.values(reads_of_def(d))).collect();
                if let Some(te) = decls.get(name) {
                    refs.extend(self.type_reads.values(reads_of_types([*te])));
                }
                let mut v: Vec<usize> = refs.iter().filter_map(|r| index.get(r).copied()).collect();
                v.sort_unstable();
                v.dedup();
                v
            })
            .collect();

        self.register_implicits(&file.items, &decls);
        for item in file.items.iter().filter(|i| !is_prelude(i.span.file)) {
            let (ItemKind::TypeDef { name, .. } | ItemKind::QuickEnum { name, .. } | ItemKind::CtorHead(CtorDecl { name, .. })) = &item.kind else { continue };
            self.redeclared.insert(name.name.clone());
        }
        // The prelude has a type for all it defines, so only what is used has to be checked.
        let mut needed: Vec<bool> = vec![false; groups.len()];
        need(&mut needed, &deps, (0..groups.len()).filter(|i| !is_prelude(groups[*i].1[0].0.span.file)));
        let mut waiting = self.candidates_first(strongly_connected(&deps), &deps, |i| groups[i].0.as_str());
        self.infer_needed(&mut waiting, &needed, &groups, &decls);
        self.settle_pending(true);
        self.check_type_definitions(&file.items);

        // `@expect = value`: type the expected value too, so errors in it are reported.
        for item in &file.items {
            for a in &item.attrs {
                if a.is("expect") {
                    if let Some(v) = &a.value {
                        self.enter_file(v.span);
                        let from = self.enter_recursive(Vec::new());
                        let ty = self.infer(v);
                        self.settle(from, &[Settling { name: "@expect", span: v.span, unmet: Unmet::Value, ty }]);
                        self.implicits.given.clear();
                    }
                }
            }
        }

        loop {
            need(&mut needed, &deps, self.used_candidates().filter_map(|n| index.get(n).copied()).collect::<Vec<_>>().into_iter());
            if !self.infer_needed(&mut waiting, &needed, &groups, &decls) {
                break;
            }
        }
        self.facts.unused = waiting.iter().flatten().map(|i| groups[*i].0.clone()).collect();

        self.record_failures();
        self.record_evidence();
        self.check_op_vars();
        self.check_expected_types(file);
    }

    /// Infers the groups of `waiting` that are `needed`, and says whether there are any.
    fn infer_needed(&mut self, waiting: &mut Vec<Vec<usize>>, needed: &[bool], groups: &[(String, Vec<(&Item, &Def)>)], decls: &HashMap<String, &TypeExpr>) -> bool {
        let (now, later): (Vec<_>, Vec<_>) = std::mem::take(waiting).into_iter().partition(|scc| needed[scc[0]]);
        *waiting = later;
        for scc in &now {
            // The prelude's modules say their types, also in a program that has no such module.
            self.s.packages.used = self.hides_types || is_prelude(groups[scc[0]].1[0].0.span.file);
            self.enter_file(groups[scc[0]].1[0].0.span);
            match groups[scc[0]].1[..] {
                [(item, def @ Def { lhs: DefLhs::Pat(p), .. })] => self.infer_top_pattern(p, item, def),
                _ => self.infer_scc(scc, groups, decls),
            }
            self.settle_pending(false);
        }
        !now.is_empty()
    }

    /// Infers `(a, b) := …` at the top of a file. No definition it needs can need it back:
    /// `milo-hir` rejects that.
    fn infer_top_pattern(&mut self, p: &Pat, item: &Item, def: &Def) {
        self.reject_expected_type(item);
        let outer = self.s.level;
        self.s.level += 1;
        let start = self.notes.len();
        let from = self.enter_recursive(Vec::new());
        let mut binds = self.pattern_def(p, item, def);
        for (name, t) in &mut binds {
            *t = self.opened_as(name, t);
        }
        let settling = [Settling { name: "this", span: item.span, unmet: Unmet::Value, ty: unknown() }];
        self.settle_known(from, &settling);
        self.decide_failures(outer + 1);
        self.settle(from, &settling);
        self.implicits.generic.clear();
        self.implicits.given.clear();
        self.check_matches();
        self.record_failures();
        let shown = mk(TyKind::Tuple(binds.iter().map(|(_, t)| t.clone()).collect()), item.span);
        for (_, n) in &mut self.notes[start..] {
            if let Noted::Inside { owner, .. } = n {
                *owner = Some(self.owners.len());
            }
        }
        let lambda_inputs = Rc::new(self.reached_from(&self.lambda_params));
        self.owners.push(Owner { ty: shown, inputs: Rc::default(), lambda_inputs });
        self.params.clear();
        self.declared_params.clear();
        self.said.clear();
        self.lambda_params.clear();
        self.written.clear();
        self.untested.clear();
        self.s.level = outer;
        for id in bound_idents(p) {
            let Some((_, ty)) = binds.iter().find(|(n, _)| *n == id.name) else { continue };
            let scheme = self.generalize(&id.name, id.span, ty);
            self.globals.insert(id.name.clone(), scheme.clone());
            self.notes.push((id.span, Noted::Global(id.name.clone())));
            self.top.push(BindingInfo { name: id.name, span: id.span, scheme, shown: ty.clone() });
        }
    }

    fn infer_scc(&mut self, scc: &[usize], groups: &[(String, Vec<(&Item, &Def)>)], decls: &HashMap<String, &TypeExpr>) {
        let outer = self.s.level;
        self.s.level += 1;
        let mut vars: Vec<Option<Ty>> = Vec::new();
        let mut generic: Vec<TvCtx> = Vec::new();
        for &i in scc {
            let name = &groups[i].0;
            if let Some(te) = decls.get(name) {
                let mut cx = TvCtx::flex(self.s.level);
                let t = self.ty_of(te, &mut cx);
                self.globals.insert(name.clone(), Scheme::declared(outer, t));
                vars.push(None);
                generic.push(cx);
            } else {
                generic.push(TvCtx::flex(self.s.level));
                let v = self.recursive_type(&groups[i].1, groups[i].1[0].0.span);
                self.globals.insert(name.clone(), Scheme::Mono(v.clone()));
                vars.push(Some(v));
            }
        }
        let mut inferred: Vec<Ty> = Vec::new();
        let mut shown: Vec<Ty> = Vec::new();
        let mut noted: Vec<std::ops::Range<usize>> = Vec::new();
        let from = self.enter_recursive(vars.iter().map(|v| v.clone().unwrap_or_else(unknown)).collect());
        self.enter_together(scc.iter().map(|&i| groups[i].0.clone()).collect(), 0);
        for (k, &i) in scc.iter().enumerate() {
            let (name, clauses) = &groups[i];
            let start = self.notes.len();
            let declared = decls.get(name).copied();
            self.check_ops(clauses, declared.map(|te| te.span));
            let signature = match (declared, &self.globals[name]) {
                (Some(_), Scheme::Poly { ty, .. }) => Some(ty.clone()),
                _ => None,
            };
            let mut fixed = TvCtx::rigid();
            let rigid = declared.map(|te| self.ty_of(te, &mut fixed));
            let of = Declared { signature: signature.as_ref(), rigid: rigid.as_ref(), member: None, vars: Some(&fixed) };
            let t = self.owned(k, |c| c.infer_group_given(clauses, of));
            noted.push(start..self.notes.len());
            inferred.push(t.clone());
            match &vars[k] {
                Some(v) => {
                    let v = v.clone();
                    shown.push(t.clone());
                    self.check(&t, &v, clauses[0].0.span, Ctx::Plain);
                }
                None => {
                    let te = decls[name];
                    let rigid = rigid.expect("it is declared");
                    self.check_declared(clauses, &t, &rigid, te.span);
                    // A module with that signature has the types of its value.
                    let known = self.ascribed_def(clauses, &t, &rigid);
                    let whole = match &known {
                        Some(known) => {
                            let known = fixed.made_generic(known, &generic[k]);
                            Some(self.opened_as(name, &known))
                        }
                        None => signature.clone(),
                    };
                    if let Some(whole) = whole {
                        let kept = self.s.keeping(&whole, &t);
                        self.globals.insert(name.clone(), Scheme::declared(outer, kept));
                    }
                    shown.push(known.unwrap_or(rigid));
                }
            }
        }
        self.leave_together(&inferred, groups[scc[0]].1[0].0.span);
        for (k, &i) in scc.iter().enumerate() {
            let (name, clauses) = &groups[i];
            let (item, def) = clauses[0];
            if !(def.is_function() && (name == "main" || item.attrs.iter().any(|a| a.is("test")))) {
                continue;
            }
            // How it ends is up to the root.
            if let (TyKind::Fn(_, result), Some(at)) = (&split_needs(&inferred[k]).1.kind, def_name_span(def)) {
                let result = result.clone();
                self.ask_for_message(&result, name, at, (self.implicit_scope(), k));
            }
        }
        let settling: Vec<Settling<'_>> = scc
            .iter()
            .enumerate()
            .map(|(k, &i)| {
                let (name, clauses) = &groups[i];
                let (item, def) = clauses[0];
                let root = name == "main" || item.attrs.iter().any(|a| a.is("test"));
                let unmet = match def.is_function() || def.is_lambda() {
                    false => Unmet::Value,
                    true if root => Unmet::Root,
                    true if def.ret.is_none() && vars[k].is_some() => Unmet::Forward,
                    true => Unmet::Refuse,
                };
                Settling { name, span: def_name_span(def).unwrap_or(item.span), unmet, ty: inferred[k].clone() }
            })
            .collect();
        self.settle_known(from, &settling);
        self.decide_failures(outer + 1);
        let added = self.settle(from, &settling);
        for (k, g) in settling.iter().enumerate().filter(|(_, g)| g.unmet == Unmet::Forward) {
            inferred[k] = needing(g.ty.clone(), added.clone());
            shown[k] = inferred[k].clone();
        }
        self.implicits.generic.clear();
        self.implicits.given.clear();
        self.check_matches();
        self.record_failures();
        let inputs = Rc::new(self.inputs());
        let lambda_inputs = Rc::new(self.reached_from(&self.lambda_params));
        for (k, range) in noted.into_iter().enumerate() {
            // What a declared function's parameters hold is known.
            let inputs = if vars[k].is_some() { inputs.clone() } else { Rc::default() };
            let owner = Owner { ty: shown[k].clone(), inputs, lambda_inputs: lambda_inputs.clone() };
            for (_, n) in &mut self.notes[range] {
                if let Noted::Inside { owner, .. } = n {
                    *owner = Some(self.owners.len());
                }
            }
            self.owners.push(owner);
            for (_, def) in &groups[scc[k]].1 {
                if let Some(span) = def_name_span(def) {
                    self.notes.push((span, Noted::Global(groups[scc[k]].0.clone())));
                }
            }
        }
        self.params.clear();
        self.declared_params.clear();
        self.lambda_params.clear();
        self.written.clear();
        self.untested.clear();
        self.s.level = outer;
        for (k, &i) in scc.iter().enumerate() {
            let (name, clauses) = &groups[i];
            // The inferred type, not the recursion variable: it is at least as
            // constrained (`t <: v`), and a call can see that it's a function.
            let span = def_name_span(clauses[0].1).unwrap_or(clauses[0].0.span);
            let scheme = match &vars[k] {
                Some(_) => self.generalize(name, span, &inferred[k]),
                None => self.globals[name].clone(),
            };
            self.know_candidate(name, &scheme);
            self.globals.insert(name.clone(), scheme.clone());
            self.top.push(BindingInfo { name: name.clone(), span, scheme, shown: shown[k].clone() });
        }
    }

    /// Infers one definition group (a value, or a function with one or more clauses).
    fn infer_group_given(&mut self, clauses: &[(&Item, &Def)], declared: Declared<'_>) -> Ty {
        let scope = self.implicit_scope();
        let around = self.type_vars.clone();
        if let Some(cx) = declared.vars {
            self.type_vars.extend(cx.vars.iter().map(|(n, t)| (n.clone(), t.clone())));
        }
        let mut tv = TvCtx::flex(self.s.level);
        let t = self.infer_clauses(clauses, declared, &mut tv);
        self.type_vars = around;
        self.callers_choose(&tv);
        self.leave_scope(scope);
        t
    }

    /// The type variables that a definition writes are up to its callers.
    fn callers_choose(&mut self, tv: &TvCtx) {
        for (name, t) in &tv.vars {
            if let TyKind::Var(v) = t.kind {
                if !self.implicits.generic.contains(&v) {
                    self.implicits.generic.push(v);
                }
                self.implicits.written_vars.insert(v, Rc::from(name.split('/').next().unwrap_or(name)));
            }
        }
    }

    fn infer_clauses(&mut self, clauses: &[(&Item, &Def)], declared: Declared<'_>, tv: &mut TvCtx) -> Ty {
        let Declared { signature, rigid, member, .. } = declared;
        let def0 = clauses[0].1;
        let needs = self.own_needs(def0, tv);
        let sealed = matches!(&def0.ret, Some((AscribeKind::Opaque, _)));
        let ret_ann = match &def0.ret {
            Some((AscribeKind::Transparent, te)) => Some((self.ty_of(te, tv), te.span)),
            Some((AscribeKind::Opaque, te)) => {
                let t = self.ty_of(te, tv);
                self.require_signature(&t, te.span);
                Some((t, te.span))
            }
            None => None,
        };
        if !def0.is_function() {
            // A top-level value has no function around it, but its blocks need a place to
            // register. `milo-hir` rejects a `?` outside them (`$nothingToExit`).
            let top = self.exits.is_empty();
            if top {
                let ret = self.fresh(def0.body.span);
                self.exits.push(FnExits { ret, declared: None, ret_used: false, blocks: Vec::new() });
            }
            self.type_vars.extend(tv.vars.iter().map(|(n, t)| (n.clone(), t.clone())));
            let wanted = ret_ann.as_ref().map(|(t, _)| t).or(signature).or(member);
            let body = match wanted.map(|t| &t.kind) {
                // What the declaration says that callers give is there for the value.
                Some(TyKind::Needs(ns, _)) => {
                    let ns = match rigid.map(|t| &t.kind) {
                        Some(TyKind::Needs(ns, _)) => ns,
                        _ => ns,
                    };
                    self.infer_receiving(&def0.body, &ns.clone())
                }
                _ => match &unwrap_parens(&def0.body).kind {
                    // `f := show` is as generic as `show`.
                    ExprKind::Ident(_) | ExprKind::Field { .. } | ExprKind::Lambda { .. } if wanted.is_none() => {
                        self.infer_raw(unwrap_parens(&def0.body))
                    }
                    _ => self.infer_literal_as(&def0.body, wanted),
                },
            };
            self.check_definition_ops(&def0.body, ret_ann.as_ref().map(|(t, _)| t).or(signature));
            if top {
                self.exits.pop();
            }
            let t = match ret_ann {
                Some((t, s)) => {
                    self.check_value(&def0.body, &body, &t, Ctx::Annotation(s));
                    if sealed { t } else { self.ascribed(&body, &t) }
                }
                None => return self.named(&def0.lhs, &body),
            };
            let t = self.named(&def0.lhs, &t);
            if sealed {
                self.note_behind(&body, &t);
            }
            return self.s.keeping(&t, &body);
        }
        self.enter_function(true);
        let n = def0.params.len();
        let ps: Vec<Ty> = def0.params.iter().map(|p| self.s.fresh(self.s.level, p.span)).collect();
        let r = match &ret_ann {
            Some((t, _)) => t.clone(),
            None => self.fresh(def0.body.span),
        };
        self.exits.push(FnExits {
            ret: r.clone(),
            declared: ret_ann.as_ref().map(|(_, s)| *s),
            ret_used: false,
            blocks: Vec::new(),
        });
        let vars: Vec<VarId> = ps.iter().filter_map(|p| if let TyKind::Var(v) = p.kind { Some(v) } else { None }).collect();
        self.params.extend(&vars);
        // Without a declaration, callers choose what they are.
        match signature.or(member) {
            Some(_) => {
                self.declared_params.extend(&vars);
                self.implicits.given.extend(vars);
            }
            None => self.implicits.generic.extend(vars),
        }
        // With no clause that takes anything, the clauses say what the parameters are.
        let covers_all = clauses.iter().any(|(_, d)| d.params.iter().all(is_irrefutable));
        let mut accepts: Vec<Vec<Option<Ty>>> = vec![Vec::new(); n];
        let param_level = self.s.level;
        let body_level = if self.s.packages.used { param_level + 1 } else { param_level };
        // What earlier clauses already handled, per parameter.
        let mut rest: Vec<Ty> = ps.clone();
        // A parameter that can be a module has the fields that the declaration says, and one that
        // takes implicits takes those.
        let mut given_modules: Vec<usize> = Vec::new();
        let mut misfit = false;
        let given = signature.or(member).map(|t| self.s.instantiate(t, self.s.level - 1, self.s.level, clauses[0].0.span));
        // What callers give, if only the declaration says it.
        let received: Vec<Need> = match rigid.or(given.as_ref()) {
            Some(t) if needs.is_empty() => split_needs(t).0.to_vec(),
            _ => Vec::new(),
        };
        if !received.is_empty() {
            let keys = self.receive(&received, def0.op_span, self.scopes.len() + 1);
            let name = def_name_span(def0).unwrap_or(clauses[0].0.span);
            self.facts.forwarded.insert(name, keys);
        }
        let given = given.map(|t| split_needs(&t).1.clone());
        if let Some(TyKind::Fn(given, _)) = given.as_ref().map(|t| &t.kind) {
            for (p, g) in ps.iter().zip(given) {
                if let TyKind::Var(v) = p.kind {
                    self.said.insert(v, g.clone());
                }
            }
            for (i, g) in given.iter().enumerate().take(n).filter(|(_, g)| matches!(g.kind, TyKind::Needs(..)) || self.can_be_module(g)).map(|(i, g)| (i, g.clone())).collect::<Vec<_>>() {
                let _ = self.s.constrain(&ps[i], &g);
                rest[i] = g;
                given_modules.push(i);
            }
        }
        // The result, if its signature leaves types open that the value has.
        let mut result: Option<Ty> = None;
        for (_, def) in clauses {
            self.push();
            let implicits = self.implicit_scope();
            if !def0.implicits.is_empty() {
                let own = if def.implicits.is_empty() { &def0.implicits } else { &def.implicits };
                if own.len() != def0.implicits.len() {
                    self.wrong_implicits(def, def0.implicits.len());
                }
                self.bind_needs(own, &def0.implicits, &needs);
            }
            let scope = self.enter_body();
            for (i, pat) in def.params.iter().enumerate().take(n) {
                let mut binds = Vec::new();
                self.s.level = param_level;
                let mut seen = rest[i].clone();
                if given_modules.contains(&i) {
                    if let Some((open, level)) = self.opened_scrutinee(&seen) {
                        seen = open;
                        self.s.level = level;
                    }
                }
                let acc = self.pat_ty(pat, Some(&seen), &mut binds, tv);
                if let (true, Some(a)) = (given_modules.contains(&i), &acc) {
                    let g = seen;
                    if clauses.len() == 1 && is_structural(pat) {
                        misfit |= !self.check_structure(&g, a, pat);
                    } else {
                        self.flow_into_pattern(&g, &g, a, pat, tv);
                    }
                }
                if let (true, Some(a)) = (covers_all, &acc) {
                    self.flow_into_pattern(&ps[i], &rest[i], a, pat, tv);
                }
                accepts[i].push(acc);
                self.s.level = body_level;
                self.bind_all(binds);
            }
            // A clause removes its pattern from later ones only if nothing else could
            // have made it fail.
            for (i, pat) in def.params.iter().enumerate().take(n) {
                let others = def.params.iter().enumerate().all(|(j, p)| j == i || is_irrefutable(p));
                if others {
                    let matched = self.pattern_set(pat, false, tv);
                    rest[i] = self.s.without(&rest[i], &matched);
                }
            }
            let declared = match signature.map(|t| &split_needs(t).1.kind) {
                Some(TyKind::Fn(_, r)) => Some(r),
                _ => None,
            };
            self.type_vars.extend(tv.vars.iter().map(|(n, t)| (n.clone(), t.clone())));
            // The functions inside are decided before this one is.
            self.callers_choose(tv);
            let body = self.infer_literal_as(&def.body, ret_ann.as_ref().map(|(t, _)| t).or(declared));
            self.check_definition_ops(&def.body, ret_ann.as_ref().map(|(t, _)| t).or(declared));
            let ctx = match &ret_ann {
                Some((_, s)) => Ctx::Annotation(*s),
                None => Ctx::Plain,
            };
            self.returning = true;
            self.check_value(&def.body, &body, &r, ctx);
            self.returning = false;
            let known = if ret_ann.is_some() && !sealed { self.ascribed(&body, &r) } else { r.clone() };
            self.leave_body(scope, def.body.span);
            if clauses.len() == 1 && !Rc::ptr_eq(&known, &r) {
                result = Some(self.leaving(known, def.body.span));
            }
            self.leave_scope(implicits);
            self.pop();
        }
        let r = result.unwrap_or(r);
        self.exits.pop();
        let holds = self.leave_function();
        if let (true, Some(TyKind::Fn(given, _))) = (misfit, given.as_ref().map(|t| &t.kind)) {
            // Reported at the pattern, so not again for the whole function.
            return needing(mk_holding(TyKind::Fn(given.clone(), r), clauses[0].0.span, holds), received);
        }
        let needs = if needs.is_empty() { received } else { needs };
        if n == 0 {
            return holding(&needing(r, needs), holds);
        }
        let said = given.map(|t| match &t.kind {
            TyKind::Fn(given, _) if given.len() == n => given.clone(),
            _ => Vec::new(),
        });
        self.check_clauses(clauses, &ps, accepts, covers_all, &given_modules, &said.unwrap_or_default(), tv);
        needing(mk_holding(TyKind::Fn(ps, r), clauses[0].0.span, holds), needs)
    }

    /// The type of a value for its uses, once it has a name.
    fn named(&mut self, lhs: &DefLhs, t: &Ty) -> Ty {
        match lhs {
            DefLhs::Name(id) => self.opened_as(&id.name, t),
            _ => self.opened(t),
        }
    }

    fn can_be_module(&self, t: &Ty) -> bool {
        match &t.kind {
            TyKind::Union(xs) => xs.iter().any(|x| self.can_be_module(x)),
            _ => self.s.is_module(t),
        }
    }

    /// The parameters of a function's clauses, as one match on all of them together. The
    /// declaration of the function says what the ones in `given` are, and `said` has the types that
    /// it gives them all.
    fn check_clauses(
        &mut self,
        clauses: &[(&Item, &Def)],
        ps: &[Ty],
        accepts: Vec<Vec<Option<Ty>>>,
        covers_all: bool,
        given: &[usize],
        said: &[Ty],
        tv: &mut TvCtx,
    ) {
        let n = ps.len();
        let whole = |def: &Def| match &def.params[..] {
            [p] => p.clone(),
            ps => Pat {
                kind: PatKind::Tuple(ps.to_vec()),
                span: Span { end: ps[n - 1].span.end, ..ps[0].span },
            },
        };
        let clauses: Vec<&Def> = clauses.iter().map(|(_, d)| *d).filter(|d| d.params.len() == n).collect();
        let rows: Vec<(Pat, bool)> = clauses.iter().map(|d| (whole(d), false)).collect();
        let sp = clauses[0].params[0].span;
        let tuple = |xs: Vec<Ty>| if n == 1 { xs[0].clone() } else { mk(TyKind::Tuple(xs), sp) };
        // What each clause accepts, with `?` for a parameter that takes anything.
        let accs: Vec<Ty> = (0..clauses.len())
            .map(|k| tuple((0..n).map(|i| accepts[i].get(k).cloned().flatten().unwrap_or_else(unknown)).collect()))
            .collect();
        if !covers_all {
            let covers: Vec<Ty> = rows.iter().map(|(p, _)| self.exact_set(p, false, tv)).collect();
            let shape = self.shape_match(&tuple(ps.to_vec()), &accs, &covers, sp);
            let columns: Vec<Ty> = match &shape.kind {
                TyKind::Tuple(xs) if n > 1 => xs.clone(),
                _ => vec![shape.clone()],
            };
            for (i, column) in columns.iter().enumerate() {
                if given.contains(&i) || accepts[i].iter().all(Option::is_none) {
                    continue;
                }
                if !self.check(&ps[i], column, clauses[0].params[i].span, Ctx::Pattern) {
                    return;
                }
            }
        }
        let name = match &clauses[0].lhs {
            DefLhs::Name(id) if clauses.len() > 1 => Some(id),
            _ => None,
        };
        let (site, span) = match name {
            Some(id) => (Site::Clauses(id.name.clone(), n), id.span),
            None => (Site::Binding, rows[0].0.span),
        };
        // The clauses have to cover what callers give. `ps` only say what the clauses take: any `T`
        // for a pattern `Y`, also if the declaration says `T \ X`.
        let covered = (0..n).map(|i| self.said_or_taken(said.get(i), &ps[i])).collect();
        self.add_match(&tuple(covered), &rows, accs, site, span);
    }

    /// The type that a declaration gives a parameter, if the clauses take it.
    fn said_or_taken(&mut self, said: Option<&Ty>, taken: &Ty) -> Ty {
        let Some(said) = said else { return taken.clone() };
        let closed = self.closed_shape(said);
        if has_unknown(&closed) {
            return taken.clone();
        }
        let saved = self.s.save();
        let fits = self.s.constrain(&closed, taken).is_ok();
        self.s.restore(saved);
        if fits { closed } else { taken.clone() }
    }

    /// Gives one pattern that must match all of `s` its type, and binds its names.
    fn destructure(&mut self, s: &Ty, pat: &Pat, tv: &mut TvCtx) -> Vec<(String, Ty)> {
        let Some((open, level)) = self.opened_scrutinee(s) else { return self.destructure_as(s, pat, tv) };
        let outer = std::mem::replace(&mut self.s.level, level);
        let binds = self.destructure_as(&open, pat, tv);
        self.s.level = outer;
        binds
    }

    fn destructure_as(&mut self, s: &Ty, pat: &Pat, tv: &mut TvCtx) -> Vec<(String, Ty)> {
        let mut binds = Vec::new();
        let Some(acc) = self.pat_ty(pat, Some(s), &mut binds, tv) else { return binds };
        if is_structural(pat) && !self.needs_shape(s) {
            if self.check_structure(s, &acc, pat) {
                self.add_match(s, &[(pat.clone(), false)], vec![acc], Site::Binding, pat.span);
            }
            return binds;
        }
        if self.needs_shape(s) {
            let covers = self.exact_set(pat, false, tv);
            let shape = self.shape_match(s, &[acc.clone()], &[covers], pat.span);
            if !self.check(s, &shape, pat.span, Ctx::Pattern) {
                return binds;
            }
        } else {
            self.flow_into_pattern(s, s, &acc, pat, tv);
        }
        self.add_match(s, &[(pat.clone(), false)], vec![acc], Site::Binding, pat.span);
        binds
    }

    // ---- Patterns ----------------------------------------------------------------------

    /// The type a pattern accepts, binding its names into `binds`.
    ///
    /// With `scrut = Some(t)` the pattern is at the top of a match: a binder or `_`
    /// accepts everything (`None`) and a binder gets `t`. Nested (`scrut = None`), a
    /// binder gets a fresh variable that the match fills in.
    fn pat_ty(&mut self, pat: &Pat, scrut: Option<&Ty>, binds: &mut Vec<(String, Ty)>, tv: &mut TvCtx) -> Option<Ty> {
        let sp = pat.span;
        match &pat.kind {
            // A variable rather than `Any`, so `Cons _ _ as whole` keeps the payload types.
            PatKind::Wild => scrut.is_none().then(|| self.fresh(sp)),
            PatKind::Bind(x) => match scrut {
                Some(t) => {
                    self.note(sp, t);
                    binds.push((x.clone(), t.clone()));
                    None
                }
                None => {
                    let v = self.fresh(sp);
                    self.note(sp, &v);
                    binds.push((x.clone(), v.clone()));
                    Some(v)
                }
            },
            PatKind::Int(_) | PatKind::Range { .. } => Some(prim(Prim::Int, sp)),
            PatKind::Float(_) => Some(prim(Prim::Float, sp)),
            PatKind::String(_) => Some(prim(Prim::String, sp)),
            PatKind::Atom(a) => Some(mk(TyKind::AtomLit(Rc::from(a.as_str())), sp)),
            PatKind::Unit => Some(prim(Prim::Unit, sp)),
            PatKind::Ctor { path, args } => {
                self.check_path_pattern(path, args.len(), sp);
                if let Some(name) = self.pattern_ctor(path) {
                    let sub: Vec<Ty> = args.iter().map(|a| self.pat_ty(a, None, binds, tv).unwrap_or_else(unknown)).collect();
                    return Some(mk(TyKind::Ctor(name, sub), sp));
                }
                if path.len() > 1 && !self.paths.contains_key(&milo_syntax::path_span(path)) {
                    // Reported. Its names are still bound.
                    args.iter().for_each(|a| drop(self.pat_ty(a, None, binds, tv)));
                    return Some(unknown());
                }
                // A plain type used as a pattern: `| Int =>`, `| List Int =>`.
                let t = pat_as_type(pat).map_or_else(unknown, |te| self.ty_of(&te, tv));
                self.written.push(t.clone());
                Some(t)
            }
            PatKind::Typed { pat: inner, ty } => {
                let t = self.ty_of(ty, tv);
                let mut inner_binds = Vec::new();
                let outer = self.s.level;
                let open = match self.opened_scrutinee(&t) {
                    Some((open, level)) if !is_irrefutable(inner) => {
                        self.s.level = level;
                        open
                    }
                    _ => t.clone(),
                };
                if let Some(acc) = self.pat_ty(inner, Some(&open), &mut inner_binds, tv) {
                    self.check(&open, &acc, inner.span, Ctx::Pattern);
                }
                self.s.level = outer;
                binds.extend(inner_binds);
                self.written.push(t.clone());
                Some(t)
            }
            PatKind::Tuple(ps) => {
                let xs = ps.iter().map(|p| self.pat_ty(p, None, binds, tv).unwrap_or_else(unknown)).collect();
                Some(mk(TyKind::Tuple(xs), sp))
            }
            PatKind::List { items, rest } => {
                let mut tail = match rest {
                    Some(r) => self.pat_ty(r, None, binds, tv).unwrap_or_else(unknown),
                    None => mk(TyKind::Ctor(Rc::from("Nil"), vec![]), sp),
                };
                for it in items.iter().rev() {
                    let h = self.pat_ty(it, None, binds, tv).unwrap_or_else(unknown);
                    tail = mk(TyKind::Ctor(Rc::from("Cons"), vec![h, tail]), sp);
                }
                Some(tail)
            }
            PatKind::Module(fields) => Some(self.module_pat_ty(fields, sp, binds, tv)),
            PatKind::Or(alts) => {
                let mut per_alt: Vec<Vec<(String, Ty)>> = Vec::new();
                let mut accs = Vec::new();
                let mut total = false;
                for a in alts {
                    let mut b = Vec::new();
                    match self.pat_ty(a, scrut, &mut b, tv) {
                        Some(t) => accs.push(t),
                        None => total = true,
                    }
                    per_alt.push(b);
                }
                let mut merged: Vec<(String, Ty)> = Vec::new();
                for b in per_alt {
                    for (name, t) in b {
                        let shared = match merged.iter().find(|(n, _)| *n == name) {
                            Some((_, w)) => w.clone(),
                            None => {
                                let w = self.fresh(sp);
                                merged.push((name.clone(), w.clone()));
                                w
                            }
                        };
                        let _ = self.s.constrain(&t, &shared);
                    }
                }
                binds.extend(merged);
                if total {
                    scrut.is_none().then(|| mk(TyKind::Any, sp))
                } else {
                    Some(mk(TyKind::Union(accs), sp))
                }
            }
            PatKind::As { pat: inner, name } => {
                let acc = self.pat_ty(inner, scrut, binds, tv);
                let whole = self.whole_type(&acc, scrut, inner, tv);
                self.note(name.span, &whole);
                binds.push((name.name.clone(), whole));
                acc
            }
            PatKind::Error => None,
        }
    }

    /// The type of `pat as name`: the matched part of the scrutinee.
    fn whole_type(&mut self, acc: &Option<Ty>, scrut: Option<&Ty>, pat: &Pat, tv: &mut TvCtx) -> Ty {
        match (acc, scrut) {
            (Some(_), Some(s)) => {
                let set = self.pattern_set(pat, true, tv);
                self.s.narrow_to(s, &set)
            }
            (Some(a), None) => a.clone(),
            (None, Some(s)) => s.clone(),
            (None, None) => unknown(),
        }
    }

    /// Gives a pattern's binders their types: the part of the scrutinee `s` that the pattern
    /// matches flows in. A binder whose type can't be tested (`(f: Int -> Int)`) must fit
    /// all that earlier branches left, `rest`.
    fn flow_into_pattern(&mut self, s: &Ty, rest: &Ty, acc: &Ty, pat: &Pat, tv: &mut TvCtx) {
        let checked = has_inferred_default(pat) || self.s.untestable(acc).is_some_and(|t| !matches!(t.kind, TyKind::Var(_)));
        if !is_open(acc) && !checked {
            return;
        }
        // A bare type has no binder to enforce the rest: `coverage.rs` reports it.
        if pat_as_type(pat).is_some() && self.s.untestable(acc).is_some_and(|t| !matches!(t.kind, TyKind::Var(_))) {
            return;
        }
        let set = self.pattern_set(pat, true, tv);
        let bound = self.s.when(acc, &[self.s.op(&set, true)]);
        if checked {
            if let Err(m) = self.s.constrain(rest, &bound) {
                self.report(rest, acc, m, pat.span, Ctx::Pattern);
            }
        } else {
            // What earlier branches took can't have the fields bound here. While `s` is still
            // being inferred, that would only complicate its type.
            let _ = self.s.constrain(if is_open(s) { s } else { rest }, &bound);
        }
    }

    // ---- Expressions -------------------------------------------------------------------

    pub fn infer(&mut self, e: &Expr) -> Ty {
        let t = self.infer_raw(e);
        self.meet(e, t)
    }

    /// `infer`, for something that may keep taking implicit arguments.
    fn infer_raw(&mut self, e: &Expr) -> Ty {
        let t = self.infer_expr(e);
        match &e.kind {
            ExprKind::Ident(name) => self.note_name(name, e.span, &t),
            ExprKind::UpperIdent(name) => self.note_ctor(name, e.span),
            _ => self.note(e.span, &t),
        }
        t
    }

    fn note_ctor(&mut self, name: &str, span: Span) {
        if let Some(c) = self.s.ctors.get(name) {
            self.notes.push((span, Noted::Ctor(c.name.clone())));
        }
    }

    /// `infer`, for something that goes where a `wanted` is expected.
    fn infer_wanted(&mut self, e: &Expr, wanted: Option<&Ty>) -> Ty {
        self.want(e, wanted);
        self.infer(e)
    }

    fn infer_expr(&mut self, e: &Expr) -> Ty {
        let sp = e.span;
        let wanted = self.wanted.take();
        match &e.kind {
            ExprKind::Int(_) => prim(Prim::Int, sp),
            ExprKind::Float(_) => prim(Prim::Float, sp),
            ExprKind::Unit => prim(Prim::Unit, sp),
            ExprKind::Atom(a) => mk(TyKind::AtomLit(Rc::from(a.as_str())), sp),
            ExprKind::String(parts) => {
                for p in parts {
                    if let StrPart::Interp(x) = p {
                        let t = self.infer(x);
                        self.ask_to_show(&t, interpolated(x), "$(…)");
                    }
                }
                prim(Prim::String, sp)
            }
            ExprKind::Ident(name) => self.lookup(name, sp),
            ExprKind::UpperIdent(name) => self.ctor_value(name, sp),
            ExprKind::Paren(inner) => self.infer_wanted(inner, wanted.as_ref()),
            ExprKind::Tuple(xs) => {
                let ts = xs.iter().map(|x| self.infer(x)).collect();
                mk(TyKind::Tuple(ts), sp)
            }
            ExprKind::List { items, rest } => {
                let elem = self.fresh(sp);
                let each = wanted.as_ref().and_then(|t| if let TyKind::Sum(n, xs) = &t.kind { (&**n == "List").then(|| xs[0].clone()) } else { None });
                for it in items {
                    let t = self.infer_wanted(it, each.as_ref());
                    self.check(&t, &elem, it.span, Ctx::ListItem);
                }
                let list = mk(TyKind::Sum(Rc::from("List"), vec![elem]), sp);
                if let Some(r) = rest {
                    let t = self.infer(r);
                    self.check(&t, &list, r.span, Ctx::Plain);
                }
                list
            }
            ExprKind::Block { stmts, trailing_semi } => self.infer_block(stmts, *trailing_semi, wanted.as_ref(), sp),
            ExprKind::Ascribe { expr, kind, ty } => {
                let t = self.infer(expr);
                match kind {
                    AscribeKind::Transparent => {
                        let mut cx = TvCtx::flex(self.s.level);
                        let a = self.ty_of(ty, &mut cx);
                        self.check_value(expr, &t, &a, Ctx::Annotation(ty.span));
                        let a = self.ascribed(&t, &a);
                        let a = self.opened(&a);
                        self.s.keeping(&a, &t)
                    }
                    AscribeKind::Opaque => {
                        let a = self.ty_of(ty, &mut TvCtx::flex(self.s.level));
                        self.require_signature(&a, ty.span);
                        self.check_value(expr, &t, &a, Ctx::Annotation(ty.span));
                        let a = self.opened(&a);
                        self.note_behind(&t, &a);
                        self.s.keeping(&a, &t)
                    }
                }
            }
            ExprKind::Field { target, field } => self.infer_field(target, field),
            ExprKind::MetaRead { target, .. } => {
                self.infer(target);
                unknown()
            }
            ExprKind::ImplicitApp { target, args } => self.infer_implicit_app(target, args, sp),
            ExprKind::Module { members } => {
                self.wanted = wanted;
                let t = self.infer_module(members, sp);
                self.check_member_ops(members, &Signature::default());
                t
            }
            ExprKind::Import(_) | ExprKind::Hole | ExprKind::Error => unknown(),
            ExprKind::OpRef(op) => {
                let lam = op_ref_lambda(*op, sp, &mut self.fresh_names);
                self.infer(&lam)
            }
            ExprKind::Todo(msg) => {
                if let Some(m) = msg {
                    self.infer(m);
                }
                mk(TyKind::Void, sp)
            }
            ExprKind::App { callee, args } => {
                if args.iter().any(|a| matches!(a.kind, ExprKind::Hole)) {
                    let lam = holes_to_lambda(e, &mut self.fresh_names);
                    return self.infer(&lam);
                }
                self.infer_app(callee, args, sp)
            }
            ExprKind::Binary { op, lhs, rhs } => self.infer_binary(e, *op, lhs, rhs),
            ExprKind::Unary { op, expr } => {
                let t = self.infer(expr);
                match op {
                    UnaryOp::Neg if self.has_modules("Neg", sp) => self.ask_to_negate(&t, sp),
                    UnaryOp::Neg => self.negate_number(&t, expr.span, sp),
                    UnaryOp::Not => {
                        self.check(&t, &Self::bool_ty(sp), expr.span, Ctx::Logic("not"));
                        Self::bool_ty(sp)
                    }
                }
            }
            ExprKind::Range { start, end, .. } => {
                for x in [start, end] {
                    let t = self.infer(x);
                    self.check(&t, &prim(Prim::Int, sp), x.span, Ctx::Plain);
                }
                mk(TyKind::Sum(Rc::from("Range"), vec![]), sp)
            }
            ExprKind::Is { expr, target } => {
                let t = self.infer(expr);
                self.is_target(&t, target, sp, &mut Vec::new());
                Self::bool_ty(sp)
            }
            ExprKind::Postfix { op, expr } => {
                let t = self.infer(expr);
                let sym = match op {
                    PostfixOp::TryBlock => "?",
                    PostfixOp::TryFn => "?!",
                    PostfixOp::Unwrap => "!!",
                };
                if *op == PostfixOp::Unwrap {
                    if let Some(need) = self.effect_need("Panics", &[]) {
                        self.require_native(need, milo_syntax::ast::unwrap_span(sp), "!!", None);
                    }
                }
                self.try_expr(sym, t, expr.span, sp)
            }
            ExprKind::Lambda { implicits, params, ret, body } => self.infer_lambda(implicits, params, ret.as_ref(), body, sp),
            ExprKind::MultiLambda(branches) => {
                self.enter_function(false);
                let p = self.lambda_param(sp);
                for given in std::mem::take(&mut self.hints).iter().filter_map(|h| h.first()) {
                    let _ = self.s.constrain(given, &p);
                }
                let ret = self.fresh(sp);
                self.exits.push(FnExits { ret: ret.clone(), declared: None, ret_used: false, blocks: Vec::new() });
                let scope = self.enter_body();
                let r = self.infer_branches(&p, branches, sp, true);
                self.leave_body(scope, sp);
                let mut r = self.leaving(r, sp);
                if self.exits.pop().is_some_and(|ex| ex.ret_used) {
                    self.check(&r, &ret, sp, Ctx::Plain);
                    r = ret;
                }
                let holds = self.leave_function();
                mk_holding(TyKind::Fn(vec![p], r), sp, holds)
            }
            ExprKind::Case { scrutinee, branches } => {
                let s = self.infer(scrutinee);
                self.wanted = wanted;
                self.infer_branches(&s, branches, scrutinee.span, true)
            }
            ExprKind::With { scrutinee, branches } => {
                let s = self.infer(scrutinee);
                self.wanted = wanted;
                self.infer_branches(&s, branches, scrutinee.span, false)
            }
            ExprKind::If { cond, then_branch, else_branch } => self.infer_if(cond, then_branch, else_branch.as_deref(), wanted.as_ref(), sp),
            ExprKind::For { pat, source, body } => {
                let src = self.infer(source);
                let elem = self.ask_to_walk(&src, source.span, sp);
                self.push();
                let mut tv = TvCtx::flex(self.s.level);
                let binds = self.destructure(&elem, pat, &mut tv);
                let scope = self.enter_body();
                self.bind_all(binds);
                let value = self.infer(body);
                self.leave_body(scope, body.span);
                let value = self.leaving(value, body.span);
                self.pop();
                // The first error stops the loop and becomes its value.
                let unit = prim(Prim::Unit, sp);
                let r = self.fresh(sp);
                let _ = self.s.constrain(&unit, &r);
                match self.loose(value, body.span, Some((r.clone(), None))) {
                    Loose::Continues => unit,
                    _ => r,
                }
            }
        }
    }

    /// Whether every value that `t` is known to have isn't a list.
    fn is_no_list(&self, t: &Ty) -> bool {
        let of = if let TyKind::Filter(b, _) = &t.kind { b } else { t };
        if let TyKind::Var(v) = of.kind {
            if let Some(said) = self.said.get(&v).filter(|_| !self.s.has_values(of)) {
                // A generic one is no list either.
                return matches!(said.kind, TyKind::Var(_)) && !self.s.has_values(said) || self.is_no_list(said);
            }
        }
        let sources = self.s.sources(t);
        !sources.is_empty()
            && sources.iter().all(|t| match &t.kind {
                TyKind::Unknown | TyKind::Any | TyKind::Void | TyKind::Var(_) | TyKind::Union(_) | TyKind::Inter(_) | TyKind::Filter(..) => false,
                TyKind::Sum(n, _) => &**n != "List",
                TyKind::Ctor(c, _) => !matches!(&**c, "Cons" | "Nil"),
                _ => true,
            })
    }

    fn ctor_value(&mut self, name: &str, sp: Span) -> Ty {
        let Some(info) = self.s.ctors.get(name).cloned() else {
            return unknown();
        };
        let args: Vec<Ty> = (0..info.n_params).map(|_| self.fresh(sp)).collect();
        let payload: Vec<Ty> = info.payload.iter().map(|p| subst(p, &args)).collect();
        let result = mk(TyKind::Ctor(info.name.clone(), payload.clone()), sp);
        if payload.is_empty() {
            result
        } else {
            mk_holding(TyKind::Fn(payload, result), sp, Holds::Only(self.nothing.clone()))
        }
    }

    fn infer_app(&mut self, callee: &Expr, args: &[Expr], sp: Span) -> Ty {
        let t = self.infer_call(callee, args, sp);
        self.opened(&t)
    }

    /// Checks the arguments of a call with a lambda among them, which learns from the others
    /// what it is given. Only a parameter that may be a module with hidden types needs that.
    fn infer_hinted_args(&mut self, ps: &[Ty], args: &[Expr], name: Option<&str>) {
        let (lambdas, others): (Vec<usize>, Vec<usize>) = (0..args.len()).partition(|&i| is_lambda(&args[i]));
        for i in others.into_iter().chain(lambdas) {
            let needs = self.needs_given_to(&ps[i]);
            if is_lambda(&args[i]) {
                self.hints = self.s.given_to(&ps[i]);
            }
            let t = if needs.is_empty() { self.infer_literal_as(&args[i], Some(&ps[i])) } else { self.infer_receiving(&args[i], &needs) };
            self.hints.clear();
            self.check_literal_ops(&args[i], &ps[i]);
            self.check_value(&args[i], &t, &ps[i], Ctx::Arg(name, i));
        }
    }

    fn infer_call(&mut self, callee: &Expr, args: &[Expr], sp: Span) -> Ty {
        let name = match &callee.kind {
            ExprKind::Ident(n) => Some(n.as_str()),
            ExprKind::Field { field, .. } => Some(field.name.as_str()),
            _ => None,
        };
        let mut callee_ty = None;
        let first = self.implicits.taken_as_argument || self.s.packages.used && args.iter().any(is_lambda) || args.iter().any(has_open_member);
        if first && !matches!(callee.kind, ExprKind::UpperIdent(_)) {
            let f = self.infer(callee);
            if let TyKind::Fn(ps, r) = &f.kind {
                if ps.len() == args.len() {
                    self.infer_hinted_args(ps, args, name);
                    return r.clone();
                }
            }
            callee_ty = Some(f);
        }
        let arg_tys: Vec<Ty> = args.iter().map(|a| self.infer_literal(a)).collect();
        // A constructor applied to its payload.
        if let ExprKind::UpperIdent(name) = &callee.kind {
            self.note_ctor(name, callee.span);
            if let Some(info) = self.s.ctors.get(name.as_str()).cloned() {
                let targs: Vec<Ty> = (0..info.n_params).map(|_| self.fresh(sp)).collect();
                let payload: Vec<Ty> = info.payload.iter().map(|p| subst(p, &targs)).collect();
                if &*info.name == "Cons" && arg_tys.len() == 2 && self.is_no_list(&arg_tys[1]) {
                    // The rest of another sequence: `Nil | Cons 'T (Queue 'T)`.
                    return mk(TyKind::Ctor(info.name.clone(), arg_tys), sp);
                }
                if payload.len() == args.len() {
                    for (i, (t, p)) in arg_tys.iter().zip(&payload).enumerate() {
                        self.check_literal_ops(&args[i], p);
                        self.check_value(&args[i], t, p, Ctx::Ctor(name));
                    }
                    // `Err $timeout` is exactly that, whatever `Err` accepts.
                    // (Not for recursive sums: a list keeps one element type.)
                    let recursive = info.owner.as_ref().is_some_and(|o| self.s.is_recursive(o));
                    let exact = info
                        .payload
                        .iter()
                        .zip(payload)
                        .zip(arg_tys)
                        .map(|((tmpl, p), t)| if !recursive && matches!(tmpl.kind, TyKind::Param(_)) { t } else { p })
                        .collect();
                    return mk(TyKind::Ctor(info.name.clone(), exact), sp);
                }
                return unknown();
            }
        }
        let f = match callee_ty {
            Some(f) => f,
            None => self.infer(callee),
        };
        // When the callee is visibly a function, check each argument on its own so the
        // diagnostic points at the right one.
        if let TyKind::Fn(ps, r) = &f.kind {
            let omitted = !args.is_empty() && ps.len() == args.len() + 1 && self.takes_options(&ps[args.len()]);
            if omitted {
                // `connect "foo"` is `connect "foo" {}`.
                let none = mk(TyKind::Module(Record { fields: Vec::new(), exact: true, declared: false, ..Record::default() }), sp);
                self.check(&none, &ps[args.len()], sp, Ctx::Arg(name, args.len()));
                self.facts.omitted.insert((sp, callee.span));
            } else if ps.len() != args.len() {
                self.report(
                    &f,
                    &f,
                    Solver::failed(&f, &f, MismatchKind::Arity { expected: ps.len(), found: args.len() }),
                    sp,
                    Ctx::Plain,
                );
                return unknown();
            }
            for (i, (t, p)) in arg_tys.iter().zip(ps).enumerate() {
                self.check_literal_ops(&args[i], p);
                self.check_value(&args[i], t, p, Ctx::Arg(name, i));
            }
            return r.clone();
        }
        let open = self.s.unfold(&f);
        let kind = &open.as_ref().unwrap_or(&f).kind;
        if let TyKind::Prim(_) | TyKind::Tuple(_) | TyKind::Ctor(..) | TyKind::AtomLit(_) | TyKind::Module(_) | TyKind::Abstract(..) = kind {
            let shown = self.s.display(&f, true);
            let mut d = Diagnostic::error("$notAFunction", format!("`{shown}` is not a function"), callee.span)
                .with_label(format!("this is `{shown}`, so it can't be called"));
            if let Some(note) = self.abstract_note(&f) {
                d = d.with_note(note);
            }
            self.diags.push(d);
            return unknown();
        }
        let r = self.fresh(sp);
        let expected = mk(TyKind::Fn(arg_tys, r.clone()), sp);
        self.check(&f, &expected, sp, Ctx::Plain);
        r
    }

    fn infer_binary(&mut self, whole: &Expr, op: BinOp, lhs: &Expr, rhs: &Expr) -> Ty {
        let sp = whole.span;
        if !matches!(op, BinOp::PipeRight | BinOp::PipeLeft | BinOp::ComposeRight | BinOp::ComposeLeft)
            && (matches!(lhs.kind, ExprKind::Hole) || matches!(rhs.kind, ExprKind::Hole))
        {
            let lam = holes_to_lambda(whole, &mut self.fresh_names);
            return self.infer(&lam);
        }
        let app = |callee: &Expr, args: Vec<Expr>| Expr {
            kind: ExprKind::App { callee: Box::new(callee.clone()), args },
            span: sp,
        };
        match op {
            BinOp::PipeRight => {
                let desugared = match &rhs.kind {
                    ExprKind::App { callee, args } => {
                        let mut new_args = args.clone();
                        match args.iter().position(|a| matches!(a.kind, ExprKind::Hole)) {
                            Some(i) => new_args[i] = lhs.clone(),
                            None => new_args.insert(0, lhs.clone()),
                        }
                        app(callee, new_args)
                    }
                    _ => app(rhs, vec![lhs.clone()]),
                };
                self.infer(&desugared)
            }
            BinOp::PipeLeft => self.infer(&app(lhs, vec![rhs.clone()])),
            BinOp::ComposeRight | BinOp::ComposeLeft => {
                let (first, second) = if op == BinOp::ComposeRight { (lhs, rhs) } else { (rhs, lhs) };
                let x = fresh_ident(&mut self.fresh_names, "cmp");
                let var = Expr { kind: ExprKind::Ident(x.clone()), span: sp };
                let body = app(second, vec![app(first, vec![var])]);
                let lam = Expr {
                    kind: ExprKind::Lambda {
                        implicits: Vec::new(),
                        params: vec![Pat { kind: PatKind::Bind(x), span: sp }],
                        ret: None,
                        body: Box::new(body),
                    },
                    span: sp,
                };
                self.infer(&lam)
            }
            BinOp::And | BinOp::Or => {
                let sym = if op == BinOp::And { "and" } else { "or" };
                let b = Self::bool_ty(sp);
                let l = self.infer(lhs);
                self.check(&l, &b, lhs.span, Ctx::Logic(sym));
                let r = self.infer(rhs);
                self.check(&r, &b, rhs.span, Ctx::Logic(sym));
                b
            }
            BinOp::Coalesce => {
                let l = self.infer(lhs);
                let success = self.try_expr("??", l, lhs.span, sp);
                let fallback = self.infer(rhs);
                if is_void(&success) {
                    return fallback;
                }
                self.check(&fallback, &success, rhs.span, Ctx::Plain);
                success
            }
            BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => {
                let (l, r) = (self.infer(lhs), self.infer(rhs));
                let signature = if matches!(op, BinOp::Eq | BinOp::Ne) { "Eq" } else { "Ord" };
                self.ask_to_compare(signature, &l, &r, sp, op.symbol());
                Self::bool_ty(sp)
            }
            BinOp::Concat | BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem if self.has_modules(signature_of(op), sp) => {
                let (l, r) = (self.infer(lhs), self.infer(rhs));
                self.ask_to_combine(op, [&l, &r], [lhs.span, rhs.span], sp)
            }
            BinOp::Concat => {
                let c = self.s.op_var(self.s.level, OpClass::Concat, "<>", sp);
                let any_list = mk(TyKind::Sum(Rc::from("List"), vec![mk(TyKind::Any, sp)]), sp);
                let allowed = mk(TyKind::Union(vec![prim(Prim::String, sp), any_list]), sp);
                let _ = self.s.constrain(&c, &allowed);
                let mut ok = true;
                for x in [lhs, rhs] {
                    let t = self.infer(x);
                    ok = ok && self.check(&t, &c, x.span, Ctx::Operator("<>", OpClass::Concat));
                }
                c
            }
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Div | BinOp::Rem => {
                let sym = op.symbol();
                let n = self.s.op_var(self.s.level, OpClass::Numeric, sym, sp);
                let _ = self.s.constrain(&n, &prim(Prim::Number, sp));
                let mut ok = true;
                for x in [lhs, rhs] {
                    let t = self.infer(x);
                    // One error per operator: stop checking after the first bad operand.
                    ok = ok && self.check(&t, &n, x.span, Ctx::Operator(sym, OpClass::Numeric));
                }
                n
            }
        }
    }

    /// The type of `l op r` for two numbers of one type.
    fn combine_alike(&mut self, op: BinOp, of: [&Ty; 2], spans: [Span; 2], sp: Span) -> Ty {
        let sym = op.symbol();
        let n = self.s.op_var(self.s.level, OpClass::Numeric, sym, sp);
        let _ = self.s.constrain(&n, &prim(Prim::Number, sp));
        let _ = of.iter().zip(spans).all(|(t, at)| self.check(t, &n, at, Ctx::Operator(sym, OpClass::Numeric)));
        n
    }

    fn negate_number(&mut self, t: &Ty, at: Span, sp: Span) -> Ty {
        let n = self.s.op_var(self.s.level, OpClass::Numeric, "-", sp);
        let _ = self.s.constrain(&n, &prim(Prim::Number, sp));
        self.check(t, &n, at, Ctx::Operator("-", OpClass::Numeric));
        n
    }

    fn lambda_param(&mut self, span: Span) -> Ty {
        let t = self.fresh(span);
        if let TyKind::Var(v) = t.kind {
            self.lambda_params.push(v);
            self.implicits.given.push(v);
        }
        t
    }

    fn infer_lambda(&mut self, implicits: &[SigMember], params: &[Pat], ret: Option<&TypeExpr>, body: &Expr, sp: Span) -> Ty {
        let mut tv = TvCtx::flex(self.s.level);
        self.enter_function(false);
        self.push();
        let implicit_scope = self.implicit_scope();
        let needs = self.needs_of(implicits, &mut tv);
        self.bind_needs(implicits, implicits, &needs);
        let declared = ret.map(|te| (self.ty_of(te, &mut tv), te.span));
        let target = declared.as_ref().map(|(t, _)| t.clone()).unwrap_or_else(|| self.fresh(body.span));
        let span = declared.as_ref().map(|(_, s)| *s);
        // A default in a parameter runs inside the function, so its `?` leaves it.
        self.exits.push(FnExits { ret: target.clone(), declared: span, ret_used: false, blocks: Vec::new() });
        let mut ps = Vec::new();
        let param_level = self.s.level;
        let scope = self.enter_body();
        let body_level = self.s.level;
        let hints = std::mem::take(&mut self.hints);
        for (i, p) in params.iter().enumerate() {
            self.s.level = param_level;
            let v = self.lambda_param(p.span);
            for given in hints.iter().filter_map(|h| h.get(i)) {
                let _ = self.s.constrain(given, &v);
            }
            let binds = self.destructure(&v, p, &mut tv);
            self.s.level = body_level;
            self.bind_all(binds);
            ps.push(v);
        }
        let b = self.infer(body);
        self.leave_body(scope, body.span);
        let b = self.leaving(b, body.span);
        let used = self.exits.pop().is_some_and(|ex| ex.ret_used);
        let r = match declared {
            Some((t, s)) => {
                self.check(&b, &t, body.span, Ctx::Annotation(s));
                t
            }
            None if used => {
                self.check(&b, &target, body.span, Ctx::Plain);
                target
            }
            None => b,
        };
        self.pop();
        self.leave_scope(implicit_scope);
        let vars = tv.vars.values().filter_map(|t| if let TyKind::Var(v) = t.kind { Some(v) } else { None });
        self.implicits.given.extend(vars);
        let holds = self.leave_function();
        match ps.is_empty() {
            true => holding(&needing(r, needs), holds),
            false => needing(mk_holding(TyKind::Fn(ps, r), sp, holds), needs),
        }
    }

    /// Branches of `case`, multi-clause lambdas (`total`) and `with` (not total).
    fn infer_branches(&mut self, s: &Ty, branches: &[Branch], scrut_span: Span, total_match: bool) -> Ty {
        let r = self.fresh(scrut_span);
        let wanted = self.wanted.take();
        let mut tv = TvCtx::flex(self.s.level);
        let covers_all = branches.iter().any(|b| b.guard.is_none() && b.patterns.iter().any(is_irrefutable));
        // The patterns of a total match say what a scrutinee is when nothing else does.
        let shaped = total_match && !covers_all && self.needs_shape(s);
        let mut accepts = Vec::new();
        let mut rows = Vec::new();
        // What earlier branches left over: the type of a binder in this one.
        let mut rest = s.clone();
        for br in branches {
            self.push();
            let mut binds = Vec::new();
            let pat = if br.patterns.len() == 1 {
                br.patterns[0].clone()
            } else {
                Pat { kind: PatKind::Or(br.patterns.clone()), span: br.span }
            };
            let acc = self.pat_ty(&pat, Some(&rest), &mut binds, &mut tv);
            if let Some(n) = &br.as_name {
                let whole = self.whole_type(&acc, Some(&rest), &pat, &mut tv);
                self.note(n.span, &whole);
                binds.push((n.name.clone(), whole));
            }
            if let (Some(a), false) = (&acc, shaped) {
                // Before the body, so a bad use of a binder is an error where it's used.
                self.flow_into_pattern(s, &rest, a, &pat, &mut tv);
            }
            self.bind_all(binds);
            if let Some(g) = &br.guard {
                let t = self.infer(g);
                self.check(&t, &Self::bool_ty(g.span), g.span, Ctx::Guard);
            } else {
                let matched = self.pattern_set(&pat, false, &mut tv);
                rest = self.s.without(&rest, &matched);
            }
            accepts.push(acc.unwrap_or_else(unknown));
            rows.push((pat, br.guard.is_some()));
            let b = self.infer_wanted(&br.body, wanted.as_ref());
            self.check(&b, &r, br.body.span, Ctx::Plain);
            self.pop();
        }
        if !total_match {
            // `with` passes on what no branch matched.
            self.check(&rest, &r, scrut_span, Ctx::Plain);
        }
        if shaped {
            let covers: Vec<Ty> =
                rows.iter().filter(|(_, guarded)| !guarded).map(|(p, _)| self.exact_set(p, false, &mut tv)).collect();
            let shape = self.shape_match(s, &accepts, &covers, scrut_span);
            if !self.check(s, &shape, scrut_span, Ctx::Plain) {
                return r;
            }
        }
        let site = if total_match { Site::Case } else { Site::With };
        self.add_match(s, &rows, accepts, site, scrut_span);
        r
    }

    /// Binds what an `is` target introduces. For a target that is a plain type, returns
    /// the values it always matches and could match, for narrowing.
    fn is_target(&mut self, t: &Ty, target: &IsTarget, sp: Span, binds: &mut Vec<(String, Ty)>) -> Option<(Ty, Ty)> {
        let mut tv = TvCtx::flex(self.s.level);
        let (row, sets) = match target {
            IsTarget::Type(te) => {
                let sets = (self.target_set(te, false, &mut tv), self.target_set(te, true, &mut tv));
                let any = Box::new(Pat { kind: PatKind::Wild, span: te.span });
                (Pat { kind: PatKind::Typed { pat: any, ty: te.clone() }, span: te.span }, Some(sets))
            }
            IsTarget::Pat(p) => {
                if let Some(acc) = self.pat_ty(p, Some(t), binds, &mut tv) {
                    self.flow_into_pattern(t, t, &acc, p, &mut tv);
                }
                let plain = binds.is_empty() && pat_as_type(p).is_some();
                let sets = plain.then(|| (self.pattern_set(p, false, &mut tv), self.pattern_set(p, true, &mut tv)));
                (p.clone(), sets)
            }
        };
        self.add_match(t, &[(row, false)], Vec::new(), Site::Is, sp);
        sets
    }

    /// What a condition binds in `then` (pattern binders), and what it says about the
    /// names it tests in each branch.
    fn infer_cond(&mut self, cond: &Expr) -> CondNames {
        let names = self.cond_names(cond);
        self.note(cond.span, &Self::bool_ty(cond.span));
        names
    }

    fn cond_names(&mut self, cond: &Expr) -> CondNames {
        match &cond.kind {
            ExprKind::Paren(inner) => self.infer_cond(inner),
            ExprKind::Binary { op: BinOp::And, lhs, rhs } => {
                let l = self.infer_cond(lhs);
                self.push();
                self.bind_all(l.then.clone());
                let r = self.infer_cond(rhs);
                self.pop();
                let mut then = l.then;
                then.extend(r.then);
                // `else` can't tell which side failed.
                CondNames { then, else_: Vec::new() }
            }
            ExprKind::Unary { op: UnaryOp::Not, expr } => {
                let c = self.infer_cond(expr);
                CondNames { then: c.else_, else_: c.then }
            }
            ExprKind::Is { expr, target } => {
                let t = self.infer(expr);
                let mut then = Vec::new();
                let narrow = self.is_target(&t, target, cond.span, &mut then);
                let mut else_ = Vec::new();
                if let (Some((under, over)), ExprKind::Ident(x)) = (narrow, &expr.kind) {
                    then.push((x.clone(), self.s.narrow_to(&t, &over)));
                    else_.push((x.clone(), self.s.without(&t, &under)));
                }
                CondNames { then, else_ }
            }
            _ => {
                let t = self.infer(cond);
                self.check(&t, &Self::bool_ty(cond.span), cond.span, Ctx::IfCond);
                CondNames::default()
            }
        }
    }

    fn infer_if(&mut self, cond: &Expr, then_b: &Expr, else_b: Option<&Expr>, wanted: Option<&Ty>, sp: Span) -> Ty {
        let names = self.infer_cond(cond);
        let r = self.fresh(sp);
        self.push();
        self.bind_all(names.then);
        let t = self.infer_wanted(then_b, wanted);
        self.check(&t, &r, then_b.span, Ctx::Plain);
        self.pop();
        self.push();
        self.bind_all(names.else_);
        let e = match else_b {
            Some(eb) => self.infer_wanted(eb, wanted),
            None => prim(Prim::Unit, sp),
        };
        self.check(&e, &r, else_b.map(|x| x.span).unwrap_or(sp), Ctx::Plain);
        self.pop();
        r
    }

    fn infer_block(&mut self, stmts: &[Stmt], trailing_semi: bool, wanted: Option<&Ty>, sp: Span) -> Ty {
        self.push();
        let exit = self.fresh(sp);
        if let Some(ex) = self.exits.last_mut() {
            ex.blocks.push((exit.clone(), false));
        }
        let mut result = prim(Prim::Unit, sp);
        let mut decls: HashMap<String, TypeExpr> = HashMap::default();
        let implicits = self.implicit_scope();
        let mut marked: HashSet<&str> = HashSet::default();
        // A statement that never finishes: the rest of the block adds nothing to its value.
        let mut unreachable = false;
        for s in stmts {
            if let Stmt::Item(item) = s {
                self.reject_expected_type(item);
            }
        }
        let mut i = 0;
        while i < stmts.len() {
            result = prim(Prim::Unit, sp);
            match &stmts[i] {
                Stmt::Expr(e) => {
                    result = self.infer_wanted(e, wanted.filter(|_| i + 1 == stmts.len() && !trailing_semi));
                    i += 1;
                    if i < stmts.len() || trailing_semi {
                        let outcome = self.loose(result.clone(), e.span, Some((exit.clone(), None)));
                        unreachable |= outcome == Loose::Exits;
                        if let (true, Some(ex)) = (outcome != Loose::Continues, self.exits.last_mut()) {
                            ex.blocks.last_mut().expect("inside the block").1 = true;
                        }
                    }
                }
                Stmt::Item(item) => match &item.kind {
                    ItemKind::Decl { name, ty } => {
                        decls.insert(name.name.clone(), ty.clone());
                        if is_implicit(item) {
                            marked.insert(&name.name);
                        }
                        let t = self.ty_of(ty, &mut TvCtx::rigid());
                        self.note(name.span, &t);
                        i += 1;
                    }
                    ItemKind::Def(def) => {
                        // Consecutive clauses of one local function.
                        let mut clauses = vec![(item, def)];
                        let mut j = i + 1;
                        if let DefLhs::Name(id) = &def.lhs {
                            while j < stmts.len() && !def.params.is_empty() {
                                let Stmt::Item(it2) = &stmts[j] else { break };
                                let ItemKind::Def(d2) = &it2.kind else { break };
                                let DefLhs::Name(id2) = &d2.lhs else { break };
                                if id2.name != id.name || d2.params.is_empty() {
                                    break;
                                }
                                clauses.push((it2, d2));
                                j += 1;
                            }
                        }
                        self.local_def(&clauses, &decls);
                        if let DefLhs::Name(id) = &def.lhs {
                            if is_implicit(item) || marked.contains(id.name.as_str()) {
                                self.add_implicit(&implicits, id, &def.body);
                            }
                        }
                        i = j;
                    }
                    _ => i += 1,
                },
            }
        }
        if unreachable {
            result = mk(TyKind::Void, sp);
        } else if trailing_semi {
            result = prim(Prim::Unit, sp);
        }
        self.pop();
        self.leave_scope(implicits);
        let used = self.exits.last_mut().and_then(|ex| ex.blocks.pop()).is_some_and(|(_, used)| used);
        if used {
            self.check(&result, &exit, sp, Ctx::Plain);
            return exit;
        }
        result
    }

    fn local_def(&mut self, clauses: &[(&Item, &Def)], decls: &HashMap<String, TypeExpr>) {
        let def = clauses[0].1;
        match &def.lhs {
            DefLhs::Name(id) => {
                let declared = decls.get(&id.name);
                self.check_ops(clauses, declared.map(|te| te.span));
                self.infer_local_groups(&[Group { id, clauses: clauses.to_vec(), declared, given: None, taking: None }]);
            }
            DefLhs::Pat(p) => {
                let binds = self.pattern_def(p, clauses[0].0, def);
                self.bind_all(binds);
            }
        }
    }

    /// Infers `(a, b) := …` and returns what it binds.
    fn pattern_def(&mut self, p: &Pat, item: &Item, def: &Def) -> Vec<(String, Ty)> {
        self.check_ops(&[(item, def)], None);
        let t = self.infer_group_given(&[(item, def)], Declared::default());
        self.destructure(&t, p, &mut TvCtx::flex(self.s.level))
    }

    /// Infers local definitions that refer to each other, or one that may refer to itself, and
    /// brings their names into scope. Returns their types.
    fn infer_local_groups(&mut self, groups: &[Group<'_>]) -> Vec<Ty> {
        let outer = self.s.level;
        self.s.level += 1;
        let mut declared: Vec<Option<Ty>> = Vec::new();
        let mut vars: Vec<Option<Ty>> = Vec::new();
        let mut open: Vec<TvCtx> = Vec::new();
        for g in groups {
            let mut cx = TvCtx::flex(self.s.level);
            let d = g.declared.map(|te| self.ty_of(te, &mut cx));
            open.push(cx);
            // A function sees itself (self-recursion); a value on its own never does.
            let mut var = None;
            if g.clauses[0].1.is_function() || groups.len() > 1 {
                let v = self.recursive_type(&g.clauses, g.id.span);
                match &d {
                    Some(t) => self.bind(&g.id.name, Scheme::declared(outer, t.clone())),
                    None => self.bind(&g.id.name, Scheme::Mono(v.clone())),
                }
                var = Some(v);
            }
            declared.push(d);
            vars.push(var);
        }
        let mut types = Vec::new();
        let mut settling: Vec<Settling<'_>> = Vec::new();
        let (generic, given) = (self.implicits.generic.len(), self.implicits.given.len());
        let from = self.enter_recursive(vars.iter().map(|v| v.clone().unwrap_or_else(unknown)).collect());
        let names = groups.iter().zip(&vars).map(|(g, v)| if v.is_some() { g.id.name.clone() } else { String::new() }).collect();
        self.enter_together(names, self.scopes.len());
        for (k, ((g, declared), var)) in groups.iter().zip(declared).zip(vars).enumerate() {
            let (notes, locals, at) = (self.notes.len(), self.locals.len(), types.len());
            let mut fixed = TvCtx::rigid();
            let rigid = g.declared.map(|te| self.ty_of(te, &mut fixed));
            let of = Declared { signature: declared.as_ref(), rigid: rigid.as_ref().or(g.taking.as_ref()), member: g.given.as_ref(), vars: Some(&fixed) };
            let t = self.owned(k, |c| c.infer_group_given(&g.clauses, of));
            if var.is_some() && declared.is_none() {
                self.name_local(&t, notes, locals);
            }
            let mut shown = t.clone();
            if let Some(te) = g.declared {
                let rigid = rigid.expect("it is declared");
                self.check_declared(&g.clauses, &t, &rigid, te.span);
                let known = self.ascribed_def(&g.clauses, &t, &rigid);
                if let Some(known) = &known {
                    shown = self.opened_as(&g.id.name, known);
                    types.push(self.s.keeping(&fixed.made_generic(&shown, &open[k]), &t));
                } else {
                    shown = rigid;
                }
            } else if let Some(v) = &var {
                self.check(&t, v, g.id.span, Ctx::Plain);
            }
            for (_, d) in &g.clauses {
                if let Some(span) = def_name_span(d) {
                    self.note(span, &shown);
                }
            }
            let def = g.clauses[0].1;
            let unmet = match () {
                _ if !(def.is_function() || def.is_lambda()) || g.given.is_some() => Unmet::Defer,
                _ if def.ret.is_some() || g.declared.is_some() => Unmet::Refuse,
                // Something else says its type, so it can't take more than that says.
                _ if def.op == DefOp::Check => Unmet::Defer,
                _ => Unmet::Forward,
            };
            settling.push(Settling { name: &g.id.name, span: g.id.span, unmet, ty: t.clone() });
            if types.len() == at {
                types.push(declared.map_or_else(|| t.clone(), |d| self.s.keeping(&d, &t)));
            }
        }
        self.leave_together(&settling.iter().map(|s| s.ty.clone()).collect::<Vec<_>>(), groups[0].id.span);
        self.settle_known(from, &settling);
        self.decide_failures(outer + 1);
        let added = self.settle(from, &settling);
        for (t, _) in types.iter_mut().zip(&settling).filter(|(_, g)| g.unmet == Unmet::Forward) {
            *t = needing(t.clone(), added.clone());
        }
        if settling.iter().all(|g| g.unmet != Unmet::Defer) {
            self.implicits.generic.truncate(generic);
            self.implicits.given.truncate(given);
        }
        self.s.level = outer;
        for (g, ty) in groups.iter().zip(&types) {
            let scheme = self.generalize(&g.id.name, g.id.span, ty);
            self.bind(&g.id.name, scheme);
        }
        types
    }

    // ---- Operator variables ------------------------------------------------------------

    fn check_op_vars(&mut self) {
        let ops = self.s.op_vars.clone();
        let mut reported: HashSet<(u32, u32)> = HashSet::default();
        for o in ops {
            let heads = self.s.lower_heads(o.var);
            let kinds: Vec<&str> = match o.class {
                OpClass::Numeric => vec!["Int", "Float"],
                OpClass::Concat => vec!["String", "List"],
            };
            let present: Vec<&(String, Span)> = kinds
                .iter()
                .filter_map(|k| heads.iter().find(|(h, _)| h == k))
                .collect();
            if present.len() < 2 {
                continue;
            }
            let site = o.inst_span.unwrap_or(o.op_span);
            if !reported.insert((site.start, site.end)) {
                continue;
            }
            let (a, sa) = present[0];
            let (b, sb) = present[1];
            let show = |k: &str| if k == "List" { "a list".to_string() } else { format!("`{k}`") };
            let mut d = Diagnostic::error(
                "$mixedOperands",
                format!("`{}` can't combine {} and {}", o.op, show(a), show(b)),
                site,
            )
            .with_label(format!("{} and {} meet here", show(a), show(b)));
            if *sa != Span::dummy() && *sa != site {
                d = d.with_secondary(*sa, format!("this is {}", show(a)));
            }
            if *sb != Span::dummy() && *sb != site {
                d = d.with_secondary(*sb, format!("this is {}", show(b)));
            }
            if o.inst_span.is_some() {
                d = d.with_secondary(o.op_span, format!("both reach this `{}`", o.op));
            }
            if o.class == OpClass::Numeric {
                d = d.with_help("`Int` and `Float` never mix implicitly; convert one side so both have the same type");
            }
            self.diags.push(d);
        }
    }
}

/// Whether `e` is a module with a function that says nothing about its parameters. What the module
/// is for does.
fn has_open_member(e: &Expr) -> bool {
    let ExprKind::Module { members } = &unwrap_parens(e).kind else { return false };
    members.iter().any(|m| match m {
        ModuleMember::Item(Item { kind: ItemKind::Def(def), .. }) => def.is_function() && !def.params.is_empty(),
        _ => false,
    })
}

/// Marks `more`, and all that they depend on.
fn need(needed: &mut [bool], deps: &[Vec<usize>], more: impl Iterator<Item = usize>) {
    let mut work: Vec<usize> = more.collect();
    while let Some(i) = work.pop() {
        if !std::mem::replace(&mut needed[i], true) {
            work.extend(&deps[i]);
        }
    }
}

fn is_lambda(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Paren(e) => is_lambda(e),
        ExprKind::Lambda { .. } | ExprKind::MultiLambda(_) => true,
        _ => false,
    }
}

fn def_name_span(def: &Def) -> Option<Span> {
    match &def.lhs {
        DefLhs::Name(id) => Some(id.span),
        _ => None,
    }
}

/// The signature of an operator that gives a result of any type.
fn signature_of(op: BinOp) -> &'static str {
    match op {
        BinOp::Add => "Add",
        BinOp::Sub => "Sub",
        BinOp::Mul => "Mul",
        BinOp::Div => "Div",
        BinOp::Rem => "Rem",
        BinOp::Concat => "Concat",
        _ => unreachable!("the others are not for this"),
    }
}


fn fresh_ident(counter: &mut u32, prefix: &str) -> String {
    *counter += 1;
    format!("__{prefix}_{counter}")
}

/// `(+)` as `\a b => a + b`.
fn op_ref_lambda(op: BinOp, sp: Span, counter: &mut u32) -> Expr {
    let a = fresh_ident(counter, "a");
    let b = fresh_ident(counter, "b");
    let id = |n: &str| Expr { kind: ExprKind::Ident(n.to_string()), span: sp };
    Expr {
        kind: ExprKind::Lambda {
            implicits: Vec::new(),
            params: vec![Pat { kind: PatKind::Bind(a.clone()), span: sp }, Pat { kind: PatKind::Bind(b.clone()), span: sp }],
            ret: None,
            body: Box::new(Expr {
                kind: ExprKind::Binary { op, lhs: Box::new(id(&a)), rhs: Box::new(id(&b)) },
                span: sp,
            }),
        },
        span: sp,
    }
}

/// `add 2 _` as `\h => add 2 h`, and `_ * 2` as `\h => h * 2` (as `milo-hir` does).
fn holes_to_lambda(e: &Expr, counter: &mut u32) -> Expr {
    let mut params = Vec::new();
    let mut fill = |x: &Expr, params: &mut Vec<Pat>| -> Expr {
        if matches!(x.kind, ExprKind::Hole) {
            let n = fresh_ident(counter, "hole");
            params.push(Pat { kind: PatKind::Bind(n.clone()), span: x.span });
            Expr { kind: ExprKind::Ident(n), span: x.span }
        } else {
            x.clone()
        }
    };
    let body = match &e.kind {
        ExprKind::App { callee, args } => Expr {
            kind: ExprKind::App {
                callee: callee.clone(),
                args: args.iter().map(|a| fill(a, &mut params)).collect(),
            },
            span: e.span,
        },
        ExprKind::Binary { op, lhs, rhs } => {
            let l = fill(lhs, &mut params);
            let r = fill(rhs, &mut params);
            Expr { kind: ExprKind::Binary { op: *op, lhs: Box::new(l), rhs: Box::new(r) }, span: e.span }
        }
        _ => e.clone(),
    };
    Expr {
        kind: ExprKind::Lambda { implicits: Vec::new(), params, ret: None, body: Box::new(body) },
        span: e.span,
    }
}

fn is_err(t: &Ty) -> bool {
    matches!(&t.kind, TyKind::Ctor(c, _) if &**c == "Err")
}

/// `None` or `Err …`: what `?` and `??` handle.
fn is_failure(t: &Ty) -> bool {
    matches!(&t.kind, TyKind::Ctor(c, _) if matches!(&**c, "None" | "Err"))
}

fn article(ty: &str) -> &'static str {
    if ty.starts_with(['A', 'E', 'I', 'O', 'U']) { "an" } else { "a" }
}

/// Whether a pattern matches every value it can be given, by its shape alone.
fn is_irrefutable(p: &Pat) -> bool {
    match &p.kind {
        PatKind::Wild | PatKind::Bind(_) => true,
        PatKind::As { pat, .. } => is_irrefutable(pat),
        PatKind::Or(alts) => alts.iter().any(is_irrefutable),
        _ => false,
    }
}

/// Reads a pattern made of PascalCase names (`List Int`) as the type it spells.
fn pat_as_type(pat: &Pat) -> Option<TypeExpr> {
    match &pat.kind {
        PatKind::Ctor { path, args } => {
            let args = args.iter().map(pat_as_type).collect::<Option<Vec<_>>>()?;
            Some(TypeExpr { kind: TypeKind::Named { path: path.clone(), args }, span: pat.span })
        }
        PatKind::Unit => Some(TypeExpr { kind: TypeKind::Unit, span: pat.span }),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `link` leaves the names of the prelude alone, and marks the others that a file doesn't know.
    #[test]
    fn the_linker_knows_the_prelude() {
        let known = BUILTIN_TYPES.iter().map(|(n, _)| *n).chain(PLANNED_TYPES.iter().copied());
        for name in known.chain(["True", "False", "Cons", "Nil", "Some", "None", "Ok", "Err", "Continue", "Break", "Less", "Equal", "Greater"]) {
            assert!(milo_syntax::PRELUDE_TYPES.contains(&name), "{name}");
        }
    }
}
