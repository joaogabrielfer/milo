//! Implicit parameters and arguments (M5; see DESIGN.md, "Implicits and effects").
//!
//! A use of something that takes implicit arguments leaves a `Requirement` for each. They are
//! decided when the definitions around them are inferred, because only then the types say which
//! module fits: it is found in the scopes around the use, or becomes a parameter of the function.

use super::packages::{expr_path, applied_alias};
use super::*;
use super::modules::unwrap_parens;
use super::purity::Carried;
use crate::{Cases, Evidence};
use milo_syntax::{evidence_name, ARITHMETIC, is_derived, shown_name, Derived, DerivedPart, FileId, DERIVABLE, IMPLICIT, IMPLICIT_FROM, IMPLICIT_USED, PRELUDE_FILE, ROOT, TUPLES_FILE};
use std::cell::{Cell, OnceCell, RefCell};

/// How deep producers can need each other (`Showable (List (List …))`).
const MAX_DEPTH: usize = 40;
/// How many candidates one use may try, with the ones for what they need.
const MAX_TRIALS: u32 = 5_000;

/// A module that can be passed implicitly, or a function that makes one.
#[derive(Debug)]
pub(super) struct Candidate {
    key: Rc<str>,
    /// Which module it is. The same one registered twice is no choice to make.
    id: Rc<str>,
    span: Span,
    /// Its definition, where it only counts if nothing else fits.
    body: Span,
    /// Whether it only counts after its definition (`implicit e`).
    after: bool,
    /// How many scopes are open where it is.
    depth: usize,
    /// Its type. `None` until it is known.
    scheme: RefCell<Option<Scheme>>,
    /// A value doesn't see itself.
    hidden: Cell<bool>,
    /// `derive` made it, so it is only for modules with exactly its fields.
    derived: bool,
}

/// The candidates of one lexical scope. A use keeps the scopes around it.
#[derive(Debug, Default)]
pub(super) struct Scope {
    own: Vec<Rc<Candidate>>,
    outer: Option<Rc<Scope>>,
    /// Which of `own` can be for a type, if there are many.
    index: OnceCell<Index>,
}

/// What a type is at first sight.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Head {
    /// A sum, for its constructors too, or a constructor of none.
    Named(Rc<str>),
    Prim(Prim),
    Atom,
    Tuple(usize),
    /// A module, by the first field that it must have.
    Module(Rc<str>),
}

/// The candidates of a scope, by their place in it.
#[derive(Debug, Default)]
struct Index {
    by_head: HashMap<(&'static str, Head), Vec<usize>>,
    /// The ones that can be for anything.
    others: Vec<usize>,
}

pub(super) struct Requirement {
    pub(super) need: Need,
    pub(super) at: Span,
    /// What takes it, for messages.
    pub(super) what: Rc<str>,
    /// What the functions around it get to know about the module.
    pub(super) carried: Carried,
    scope: Rc<Scope>,
    slot: usize,
    /// Which of the definitions inferred together it is in.
    owner: usize,
    /// The candidates that need it for the same thing that they give.
    without: Vec<Rc<Candidate>>,
    /// Whether an operator needs it, which the runtime may do itself.
    native: bool,
    /// Whether it can do without: a message for an error.
    optional: bool,
    /// What is compared, if it is for a comparison.
    compared: Option<(Ty, Ty)>,
}

/// A question that the search is answering, and the candidate that it is trying.
struct Step {
    /// Empty until something is searched for that may be the same.
    goal: String,
    trying: Option<Rc<Candidate>>,
}

/// The candidates that `path` is already trying for `goal`.
fn tried_for(path: &[Step], goal: &str) -> Vec<Rc<Candidate>> {
    path.iter().filter(|s| s.goal == goal).filter_map(|s| s.trying.clone()).collect()
}

/// The evidence for one implicit argument, by its place in `Implicits::slots`.
#[derive(Clone)]
enum Slot {
    Open,
    Given(usize),
    Name(Rc<str>, Vec<usize>),
    Cases(Rc<Cases>, Vec<usize>),
    Native(Evidence),
}

/// How a definition treats what it can't find.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Unmet {
    /// It becomes a parameter.
    Forward,
    /// It is an error.
    Refuse,
    /// The same, for a value outside of functions. The root still lets it stop the program.
    Value,
    /// The root gives all effects: `main` and tests.
    Root,
    /// The function around it decides.
    Defer,
}

/// A definition whose requirements are being decided.
pub(super) struct Settling<'a> {
    pub name: &'a str,
    /// The name of its first clause.
    pub span: Span,
    pub unmet: Unmet,
    /// Its type, for the variables that only its result has.
    pub ty: Ty,
}

/// A use of a function inside its own definition, which passes on what the function turns out to
/// take.
struct OwnUse {
    at: Span,
    scope: Rc<Scope>,
    owner: usize,
    /// The definition that is used.
    of: usize,
    carried: Carried,
}

/// Functions being inferred together: their types while they are, and their uses.
struct Recursive {
    types: Vec<Ty>,
    uses: Vec<OwnUse>,
    /// `Implicits::added` for the definitions around them.
    added_outside: Vec<(Need, Rc<Candidate>)>,
}

#[derive(Default)]
pub(super) struct Implicits {
    scope: Rc<Scope>,
    files: HashMap<FileId, Rc<Scope>>,
    prelude: Rc<Scope>,
    globals: HashMap<String, Rc<Candidate>>,
    requirements: Vec<Requirement>,
    slots: Vec<Slot>,
    /// The slots of each use.
    uses: HashMap<Span, Vec<usize>>,
    recursive: Vec<Recursive>,
    /// Where the evidence goes for a use of the name being looked up: all of `f.{…}`.
    explicit: Option<Span>,
    /// Which of the definitions inferred together is being inferred.
    owner: usize,
    /// The type variables that callers choose: parameters without a type, and `'T`.
    pub(super) generic: Vec<VarId>,
    /// How the source calls them.
    /// The types that modules which aren't chosen yet will say.
    awaited: Vec<VarId>,
    /// Where the source of each `for` that asks for a `Sequence` is.
    pub(super) walked: HashMap<Span, Span>,
    pub(super) written_vars: HashMap<VarId, Rc<str>>,
    /// Parameters that may get their type from what is around their function.
    pub(super) given: Vec<VarId>,
    /// Whether some parameter is a function that takes implicit arguments.
    pub(super) taken_as_argument: bool,
    /// What the signature of a definition was read as, by its operator.
    prepared: HashMap<Span, (HashMap<String, Ty>, Vec<Need>)>,
    /// The parameters added so far to the definitions being decided.
    added: Vec<(Need, Rc<Candidate>)>,
    trials: u32,
    /// Whether the search came back to a requirement, or went on for too long.
    endless: bool,
    names: u32,
    /// What `callers_reach` found, while it stays true.
    reached: Option<HashSet<VarId>>,
    /// Everything in `callers_reach`, and maybe more.
    pub(super) may_reach: Reach,
    /// The variable that each stand-in is for.
    stands_for: Vec<(Ty, VarId)>,
    /// How many stand-ins got a name.
    stand_ins: u32,
    input_params: HashMap<String, Rc<[bool]>>,
    /// The signatures that were asked for.
    templates: HashMap<String, Ty>,
    /// A derived module that would fit, but for a type with other fields.
    inexact: Option<Span>,
    /// A union with cases that no test tells apart.
    mixed: bool,
    /// What a case of a union has no module for.
    lacking: Option<String>,
    /// How much of the root the search can use.
    root: Root,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Root {
    #[default]
    Nothing,
    /// Only `Panics`.
    Stops,
    Everything,
}

/// The effect that a signature of the prelude is, by its member.
fn effect(module: &Ty) -> Option<Effect> {
    let r = record(module)?;
    let is = |n| r.get(n).is_some();
    match r.fields.len() {
        1 if is("write") => Some(Effect::Writes),
        1 if is("panic") => Some(Effect::Panics),
        1 if ["print", "read_line", "args", "now", "entropy"].into_iter().any(is) => Some(Effect::Base),
        _ => None,
    }
}

impl Implicits {
    /// Leaves out the variables of `generic` and `given` after these many.
    pub(super) fn forget(&mut self, generic: usize, given: usize) {
        self.generic.truncate(generic);
        self.given.truncate(given);
        let [a, b] = self.may_reach.roots;
        self.may_reach.roots = [a.min(generic), b.min(given)];
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    Writes,
    Panics,
    /// Another part of the root.
    Base,
}

/// Which modules to use for a requirement.
#[derive(Clone)]
enum Choice {
    Use(Rc<Candidate>, Vec<Choice>),
    /// The runtime does what the module would.
    Native(Evidence),
    /// A module that is made from those of the cases of a union.
    Cases(Rc<Cases>, Rc<[Need]>, Vec<Choice>),
    /// Nothing gives it yet, apart from these, which are what needs it.
    Missing(Vec<Rc<Candidate>>),
}

enum Found {
    One(Choice),
    /// A producer fits, but something that it needs is missing.
    Partly(Choice),
    Several(Vec<Rc<Candidate>>),
    Nothing,
}

/// The variables that are types of the module `t`: a use decides them with the module.
fn member_vars(t: &Ty) -> Vec<(VarId, Rc<str>)> {
    let of = |m: &TypeMember| if let TyKind::Var(v) = m.ty.kind { Some((v, m.name.clone())) } else { None };
    record(t).map_or_else(Vec::new, |r| r.types.iter().filter_map(of).collect())
}

/// The variables that a module for `need` says: its types, and what its functions only give.
/// Without types, a module is found by all that its functions mention.
fn said_vars(need: &Ty) -> Vec<VarId> {
    let Some(r) = record(need).filter(|r| !r.types.is_empty()) else { return Vec::new() };
    let mut taken = Vec::new();
    for f in &r.fields {
        match &f.ty.kind {
            TyKind::Fn(params, _) => params.iter().for_each(|p| vars_in(p, &mut taken)),
            _ => vars_in(&f.ty, &mut taken),
        }
    }
    let mut all = Vec::new();
    vars_in(need, &mut all);
    let own: Vec<VarId> = member_vars(need).into_iter().map(|(v, _)| v).collect();
    all.retain(|v| own.contains(v) || !taken.contains(v));
    all
}

/// What `S.R` is where a type is read that `S` is an implicit parameter of.
pub(super) fn needed_type(path: &[Ident], args: &[TypeExpr], cx: &TvCtx) -> Option<Ty> {
    let ([module, member], []) = (path, args) else { return None };
    let name = format!("{}.{}", module.name, member.name);
    let key = if let TvMode::Template = cx.mode { format!("var:{name}") } else { name };
    cx.vars.get(&key).cloned()
}

/// Takes the types of `needs` out of scope. `cx` keeps the variables under names that nothing has.
pub(super) fn leave_needs(needs: &[Need], cx: &mut TvCtx) {
    for n in needs {
        let start = format!("{}{}.", if let TvMode::Template = cx.mode { "var:" } else { "" }, n.name);
        let own: Vec<String> = cx.vars.keys().filter(|k| k.starts_with(&start)).cloned().collect();
        for k in own {
            let t = cx.vars.remove(&k).expect("it is there");
            cx.vars.insert(format!("{k}~{}", cx.vars.len()), t);
        }
    }
}

/// Whether `signature` is one of an operator that gives a result of any type.
fn is_arithmetic(signature: &str) -> bool {
    ARITHMETIC.iter().any(|(s, _)| *s == signature)
}

/// Whether a definition is marked `@implicit`.
pub(super) fn is_implicit(item: &Item) -> bool {
    item.attrs.iter().any(|a| a.is("implicit"))
}

/// The groups of definitions with the candidates, and what those need, before the others. Their
/// types are then known where they are needed.
pub(super) fn implicits_first(sccs: Vec<Vec<usize>>, deps: &[Vec<usize>], is_candidate: &dyn Fn(usize) -> bool) -> Vec<Vec<usize>> {
    let mut first = vec![false; deps.len()];
    let mut work: Vec<usize> = (0..deps.len()).filter(|i| is_candidate(*i)).collect();
    while let Some(i) = work.pop() {
        if !std::mem::replace(&mut first[i], true) {
            work.extend(&deps[i]);
        }
    }
    let (mut before, after): (Vec<_>, Vec<_>) = sccs.into_iter().partition(|scc| scc.iter().any(|i| first[*i]));
    before.extend(after);
    before
}

impl Candidate {
    /// Whether `at` is in its definition. A derived one is written to use itself.
    fn is_around(&self, at: Span) -> bool {
        !self.derived && self.body.file == at.file && self.body.start <= at.start && at.end <= self.body.end
    }
}

impl Checker {
    // ---- Parameters ----------------------------------------------------------------------

    /// The signatures of implicit parameters.
    pub(super) fn needs_of(&mut self, implicits: &[SigMember], cx: &mut TvCtx) -> Vec<Need> {
        let mut needs = Vec::new();
        for (name, te) in implicit_params(implicits) {
            let errors = self.diags.len();
            let ty = self.ty_of(te, cx);
            if matches!(ty.kind, TyKind::Unknown) && self.diags.len() == errors {
                self.facts.planned.insert(te.span);
                continue;
            }
            let ty = self.with_types_named(&name.name, &ty, cx);
            let written = self.written_need(te, cx);
            needs.push(Need { name: Rc::from(name.name.as_str()), ty, written, from: None });
        }
        needs
    }

    /// The types that only the module `name` says are type variables, called `S.R`: what the
    /// callers give decides them, like the other types.
    fn with_types_named(&mut self, name: &str, t: &Ty, cx: &mut TvCtx) -> Ty {
        let hidden = Solver::hidden_members(t);
        if hidden.is_empty() {
            return t.clone();
        }
        let TyKind::Exists(ids, body) = &t.kind else { unreachable!("it hides types") };
        let known: Vec<(u32, TypeMember)> = hidden
            .into_iter()
            .filter(|(_, m)| m.params.is_empty())
            .map(|(id, m)| (id, TypeMember { ty: self.written_var(&format!("{name}.{}", m.name), cx, t.prov), ..m }))
            .collect();
        let left: Vec<u32> = ids.iter().filter(|id| !known.iter().any(|(k, _)| k == *id)).copied().collect();
        let body = self.s.fill(body, &known);
        if left.is_empty() { body } else { mk(TyKind::Exists(left.into(), body), t.prov) }
    }

    /// Reports a use of an implicit parameter whose signature the prelude doesn't have yet.
    pub(super) fn report_planned(&mut self, t: &Ty, name: &str, span: Span) {
        if !matches!(t.kind, TyKind::Unknown) || !self.facts.planned.contains(&t.prov) {
            return;
        }
        self.push_once(
            Diagnostic::error("$unknownType", format!("the signature of `{name}` isn't in the prelude yet"), t.prov)
                .with_label("the compiler doesn't have this one")
                .with_secondary(span, "so nothing says what this is")
                .with_help("declare the signature in this file, as in `Showable T :: { show: T -> String }`"),
        );
    }

    /// `Showable 'T` as it is written, for messages.
    fn written_need(&mut self, te: &TypeExpr, cx: &mut TvCtx) -> Option<Written> {
        let TypeKind::Named { path, args } = &te.kind else { return None };
        let [name] = &path[..] else { return None };
        let inputs = self.input_params(&name.name)?;
        if inputs.len() != args.len() {
            return None;
        }
        let errors = self.diags.len();
        let kinds = self.alias_kinds.get(&name.name).cloned().unwrap_or_default();
        let args = args.iter().zip(inputs.iter()).enumerate().map(|(i, (a, input))| match kinds.get(i) {
            Some(n) if *n > 0 => (self.family(a, *n, cx), !input),
            _ => (self.ty_of(a, cx), !input),
        });
        let args = args.collect();
        self.diags.truncate(errors);
        Some(Written { name: Rc::from(name.name.as_str()), args })
    }

    /// Which parameters of the `::` type `name` a module of that type only takes (`'T` in
    /// `Showable 'T`).
    fn input_params(&mut self, name: &str) -> Option<Rc<[bool]>> {
        if let Some(known) = self.implicits.input_params.get(name) {
            return Some(known.clone());
        }
        let (params, body) = self.aliases.get(name).cloned()?;
        if let Some(kinds) = self.alias_kinds.get(name) {
            // Functions both take and give them.
            return Some(kinds.iter().map(|_| false).collect());
        }
        let errors = self.diags.len();
        let t = applied_alias(self, name, &params, &body);
        self.diags.truncate(errors);
        let uses = self.s.uses_of_params(&t, params.len());
        let inputs: Rc<[bool]> = uses.iter().map(|(output, input)| *input && !output).collect();
        self.implicits.input_params.insert(name.to_string(), inputs.clone());
        Some(inputs)
    }

    /// Reads the implicit parameters of a function for its uses inside its own definition.
    pub(super) fn prepare_needs(&mut self, def: &Def) -> Vec<Need> {
        if def.implicits.is_empty() {
            return Vec::new();
        }
        let mut tv = TvCtx::flex(self.s.level);
        let needs = self.needs_of(&def.implicits, &mut tv);
        self.implicits.prepared.insert(def.op_span, (tv.vars, needs.clone()));
        needs
    }

    /// The implicit parameters of a definition, whose type variables are in `tv` from here on.
    pub(super) fn own_needs(&mut self, def: &Def, tv: &mut TvCtx) -> Vec<Need> {
        match self.implicits.prepared.remove(&def.op_span) {
            Some((vars, needs)) => {
                tv.vars = vars;
                needs
            }
            None => self.needs_of(&def.implicits, tv),
        }
    }

    /// Brings implicit parameters into scope, by name and as candidates.
    /// `first` are the ones that `needs` was read from.
    pub(super) fn bind_needs(&mut self, implicits: &[SigMember], first: &[SigMember], needs: &[Need]) {
        let mut own = Vec::new();
        let mut needs = needs.iter();
        for ((name, te), (_, read)) in implicit_params(implicits).zip(implicit_params(first)) {
            if self.facts.planned.contains(&read.span) {
                self.facts.planned.insert(te.span);
                self.bind(&name.name, Scheme::Mono(mk(TyKind::Unknown, te.span)));
                continue;
            }
            let Some(need) = needs.next() else { break };
            let t = self.opened_as(&name.name, &need.ty);
            self.note(name.span, &t);
            self.bind(&name.name, Scheme::Mono(t.clone()));
            own.push(candidate(evidence_name(&name.name, name.span), name.span, Some(Scheme::Mono(t)), self.scopes.len()));
        }
        self.enter_scope(own);
    }

    /// Makes `needs` candidates without a name in the source. Returns the names that the evidence
    /// has. `depth` is how many scopes are open where they are.
    pub(super) fn receive(&mut self, needs: &[Need], at: Span, depth: usize) -> Vec<String> {
        let mut own = Vec::new();
        let mut keys = Vec::new();
        for need in needs {
            let key = self.new_key("got");
            let t = self.opened(&need.ty);
            own.push(candidate(key.clone(), at, Some(Scheme::Mono(t)), depth));
            keys.push(key);
        }
        self.enter_scope(own);
        keys
    }

    fn new_key(&mut self, kind: &str) -> String {
        self.implicits.names += 1;
        format!("{IMPLICIT}{kind}~{}", self.implicits.names)
    }

    // ---- Scopes --------------------------------------------------------------------------

    pub(super) fn implicit_scope(&self) -> Rc<Scope> {
        self.implicits.scope.clone()
    }

    pub(super) fn leave_scope(&mut self, outer: Rc<Scope>) {
        self.implicits.scope = outer;
    }

    fn enter_scope(&mut self, own: Vec<Rc<Candidate>>) {
        if !own.is_empty() {
            let outer = Some(self.implicits.scope.clone());
            self.implicits.scope = Rc::new(Scope { own, outer, index: OnceCell::new() });
        }
    }

    /// The candidate for a definition. `implicit e` and `use` are about the module that they name.
    fn definition(&self, id: &Ident, body: &Expr, scheme: Option<Scheme>) -> Rc<Candidate> {
        let from = id.name.contains(IMPLICIT_FROM);
        let named = expr_path(body).filter(|_| from || id.name.contains(IMPLICIT_USED)).unwrap_or_else(|| id.name.clone());
        // What it names can be another `implicit e`.
        let same = self.implicits.globals.get(&named).map_or_else(|| Rc::from(named), |c| c.id.clone());
        let key = Rc::from(evidence_name(&id.name, id.span));
        let scheme = scheme.filter(|s| !matches!(s, Scheme::Mono(t) | Scheme::Poly { ty: t, .. } if matches!(t.kind, TyKind::Unknown)));
        Rc::new(Candidate { key, id: same, span: id.span, after: from, depth: self.scopes.len(), scheme: RefCell::new(scheme), hidden: Cell::new(false), derived: is_derived(body.span.file), body: body.span })
    }

    /// Adds a definition of a block to the scope of the block, which started when `outer` was the
    /// scope.
    pub(super) fn add_implicit(&mut self, outer: &Rc<Scope>, id: &Ident, body: &Expr) {
        let scheme = self.scopes.iter().rev().find_map(|s| s.get(&id.name)).cloned();
        let c = self.definition(id, body, scheme);
        let own = if Rc::ptr_eq(&self.implicits.scope, outer) { Vec::new() } else { self.implicits.scope.own.clone() };
        let own = own.into_iter().chain([c]).collect();
        self.implicits.scope = Rc::new(Scope { own, outer: Some(outer.clone()), index: OnceCell::new() });
    }

    /// The type of a candidate that is written, for uses that are checked before it.
    fn written_scheme(&mut self, def: &Def, declared: Option<&TypeExpr>) -> Option<Scheme> {
        let te = declared.or(def.ret.as_ref().map(|(_, te)| te))?;
        let types = implicit_params(&def.implicits).map(|(_, t)| t).chain([te]);
        if !self.type_reads.values(reads_of_types(types)).is_empty() {
            return None;
        }
        let errors = self.diags.len();
        self.s.level += 1;
        let mut tv = TvCtx::flex(self.s.level);
        let needs = self.needs_of(&def.implicits, &mut tv);
        let t = self.ty_of(te, &mut tv);
        // One that takes implicits can name their types, which aren't known here.
        let t = if def.implicits.is_empty() { self.with_written_types(&t, &def.body, &tv) } else { t };
        self.s.level -= 1;
        self.diags.truncate(errors);
        if matches!(t.kind, TyKind::Unknown) {
            return None;
        }
        Some(Scheme::declared(self.s.level, needing(t, needs)))
    }

    /// `t` with the types that the module literal `body` writes for the ones that `t` leaves open.
    fn with_written_types(&mut self, t: &Ty, body: &Expr, tv: &TvCtx) -> Ty {
        let (TyKind::Exists(..), ExprKind::Module { members }) = (&t.kind, &unwrap_parens(body).kind) else { return t.clone() };
        let around = std::mem::replace(&mut self.type_vars, tv.vars.clone());
        self.let_mention(members);
        self.type_vars = around;
        let known = Record { types: self.types_of_literal(members), ..Record::default() };
        self.s.instantiate_hidden(t, &known).unwrap_or_else(|_| t.clone())
    }

    /// Finds the candidates at the top of each file.
    pub(super) fn register_implicits(&mut self, items: &[Item], decls: &HashMap<String, &TypeExpr>) {
        let marked: HashSet<&str> = items
            .iter()
            .filter(|i| is_implicit(i))
            .filter_map(|i| if let ItemKind::Decl { name, .. } = &i.kind { Some(name.name.as_str()) } else { None })
            .collect();
        let mut files: HashMap<FileId, Vec<Rc<Candidate>>> = HashMap::default();
        for item in items {
            let ItemKind::Def(def) = &item.kind else { continue };
            let DefLhs::Name(id) = &def.lhs else { continue };
            if !is_implicit(item) && !marked.contains(id.name.as_str()) && id.name != ROOT || self.implicits.globals.contains_key(&id.name) {
                continue;
            }
            let scheme = self.written_scheme(def, decls.get(&id.name).copied());
            let c = self.definition(id, &def.body, scheme);
            self.implicits.globals.insert(id.name.clone(), c.clone());
            if id.name == ROOT {
                continue;
            }
            files.entry(id.span.file).or_default().push(c);
        }
        // The prelude is outside of every file.
        let prelude = Rc::new(Scope { own: [PRELUDE_FILE, TUPLES_FILE].iter().filter_map(|f| files.remove(f)).flatten().collect(), outer: None, index: OnceCell::new() });
        self.implicits.files = files.into_iter().map(|(f, own)| (f, Rc::new(Scope { own, outer: Some(prelude.clone()), index: OnceCell::new() }))).collect();
        self.implicits.prelude = prelude;
    }

    /// `implicits_first` for the definitions of all files, whose names `name` gives.
    pub(super) fn candidates_first<'n>(&self, sccs: Vec<Vec<usize>>, deps: &[Vec<usize>], name: impl Fn(usize) -> &'n str) -> Vec<Vec<usize>> {
        if self.implicits.globals.is_empty() {
            return sccs;
        }
        implicits_first(sccs, deps, &|i| self.implicits.globals.contains_key(name(i)))
    }

    pub(super) fn wrong_implicits(&mut self, def: &Def, takes: usize) {
        let plural = if takes == 1 { "parameter" } else { "parameters" };
        self.diags.push(
            Diagnostic::error("$arityMismatch", format!("every clause has the same implicit parameters, and the first has {takes} {plural}"), def.implicits[0].span)
                .with_label(format!("this clause has {}", def.implicits.len()))
                .with_help("write them once, in the first clause"),
        );
    }

    /// Starts on something at the top of a file.
    pub(super) fn enter_file(&mut self, span: Span) {
        self.implicits.scope = self.implicits.files.get(&span.file).unwrap_or(&self.implicits.prelude).clone();
    }

    /// The type of a candidate at the top of a file, now that it is inferred.
    pub(super) fn know_candidate(&mut self, name: &str, scheme: &Scheme) {
        if let Some(c) = self.implicits.globals.get(name) {
            *c.scheme.borrow_mut() = Some(scheme.clone());
        }
    }

    /// Finds the candidates of a module literal, which all its members see.
    pub(super) fn member_implicits(&mut self, groups: &[Group<'_>], members: &[&Item]) -> Vec<(String, Rc<Candidate>)> {
        let marked = |name: &str| {
            members.iter().filter(|i| is_implicit(i)).any(|i| match &i.kind {
                ItemKind::Decl { name: id, .. } | ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) => id.name == name,
                _ => false,
            })
        };
        let mut found = Vec::new();
        for g in groups.iter().filter(|g| marked(&g.id.name)) {
            let def = g.clauses[0].1;
            let scheme = self.written_scheme(def, g.declared);
            found.push((g.id.name.clone(), self.definition(g.id, &def.body, scheme)));
        }
        self.enter_scope(found.iter().map(|(_, c)| c.clone()).collect());
        found
    }

    /// Hides values from themselves while they are inferred, or shows them and their types.
    pub(super) fn infer_member_candidates(&mut self, found: &[(String, Rc<Candidate>)], groups: &[Group<'_>], done: bool) {
        for (name, c) in found {
            let Some(g) = groups.iter().find(|g| g.id.name == *name) else { continue };
            c.hidden.set(!done && !g.clauses[0].1.is_function());
            if done {
                *c.scheme.borrow_mut() = self.scopes.last().and_then(|s| s.get(name)).cloned();
            }
        }
    }

    // ---- Uses ----------------------------------------------------------------------------

    /// The type of `e` where a value is needed: what it takes implicitly is asked for here.
    pub(super) fn meet(&mut self, e: &Expr, t: Ty) -> Ty {
        let TyKind::Needs(needs, rest) = &t.kind else { return t };
        let what = what_takes(e);
        if matches!(&unwrap_parens(e).kind, ExprKind::Ident(n) if self.is_builtin(n)) {
            let slots = needs.iter().map(|n| self.native_slot(n.clone(), e.span, &what, None)).collect();
            let rest = self.given_with(rest, needs.len());
            self.implicits.uses.insert(e.span, slots);
            return rest;
        }
        let slots = needs.iter().map(|n| self.require(n.clone(), e.span, &what)).collect();
        let rest = self.given_with(rest, needs.len());
        self.implicits.uses.insert(e.span, slots);
        rest
    }

    /// `t`, a function that carries the modules of the last `n` requirements.
    fn given_with(&mut self, t: &Ty, n: usize) -> Ty {
        if !matches!(t.kind, TyKind::Fn(..)) {
            return t.clone();
        }
        let mut more = Vec::new();
        for i in self.implicits.requirements.len() - n..self.implicits.requirements.len() {
            let r = &self.implicits.requirements[i];
            if self.s.may_carry(&r.need.ty) {
                let (name, at, effect) = (r.what.clone(), r.at, Some(Rc::from(self.s.display_need(&r.need))));
                let ty = self.fresh(at);
                self.implicits.requirements[i].carried.push((usize::MAX, ty.clone()));
                more.push(Capture { name, at, ty, effect });
            }
        }
        match &t.holds {
            Holds::Only(cs) if !more.is_empty() => holding(t, Holds::Only(cs.iter().cloned().chain(more).collect())),
            _ => t.clone(),
        }
    }

    fn require(&mut self, need: Need, at: Span, what: &Rc<str>) -> usize {
        let scope = self.implicits.scope.clone();
        let carried = self.carry(&need, what, at);
        self.require_in(need, at, what, scope, self.implicits.owner, Vec::new(), carried)
    }

    /// Whether the program has the implicit `name`, at the top of a file or of the prelude.
    pub(super) fn knows_implicit(&self, name: &str) -> bool {
        self.implicits.globals.contains_key(name)
    }

    /// Which of the definitions inferred together is being inferred.
    pub(super) fn owner(&self) -> usize {
        self.implicits.owner
    }

    /// Whether a `Try` of the program may be for one of `parts`, for a use at `at`.
    pub(super) fn may_split(&self, parts: &[Ty], scope: &Rc<Scope>, at: Span) -> bool {
        let is_hidden = |t: &Ty| matches!(t.kind, TyKind::Abstract(..));
        let is_for = |t: &Ty| {
            let head = self.head(t);
            match t.kind {
                TyKind::Var(_) => true,
                _ if is_hidden(t) => parts.iter().any(is_hidden),
                _ => head.is_some() && parts.iter().any(|p| self.head(p) == head),
            }
        };
        let mut scope = Some(scope);
        while let Some(s) = scope.filter(|s| !Rc::ptr_eq(s, &self.implicits.prelude)) {
            let fits = |c: &Rc<Candidate>| match &*c.scheme.borrow() {
                Some(Scheme::Mono(t) | Scheme::Poly { ty: t, .. }) => {
                    matches!(self.subject(split_needs(t).1), Some(("Try", of)) if self.s.sources(&of).iter().any(is_for))
                }
                None => false,
            };
            if s.own.iter().any(|c| !c.is_around(at) && fits(c)) {
                return true;
            }
            scope = s.outer.as_ref();
        }
        false
    }

    /// Asks for the module that splits a value of the type `t`, which `of` is without what else
    /// gets to `t`. It says the types in `gives`: of a success and of a failure.
    pub(super) fn ask_to_split(&mut self, of: &Ty, t: &Ty, gives: [&Ty; 2], sym: &str, at: Span, (scope, owner): (Rc<Scope>, usize)) {
        let whole = subst(&self.template("Try").expect("the program names it"), std::slice::from_ref(t));
        let TyKind::Exists(_, body) = &whole.kind else { return };
        let given = |m: &TypeMember| gives[usize::from(&*m.name == "Failure")].clone();
        let known: Vec<(u32, TypeMember)> =
            Solver::hidden_members(&whole).into_iter().map(|(id, m)| (id, TypeMember { ty: given(&m), ..m })).collect();
        let ty = self.s.fill(body, &known);
        let need = Need { name: Rc::from("T"), ty, written: Some(Written { name: Rc::from("Try"), args: vec![(of.clone(), false)] }), from: None };
        // It is `Pure`, so nothing around it carries effects because of it.
        let slot = self.require_in(need, at, &Rc::from(sym), scope, owner, Vec::new(), Vec::new());
        self.implicits.requirements.last_mut().expect("just added").native = true;
        self.implicits.uses.insert(at, vec![slot]);
        self.decide_last();
    }

    /// Asks for the `Error` of what is in the `Err`s of `of`, for the expression or the definition at
    /// `at`. Without one, the runtime shows the error as it shows any value.
    pub(super) fn ask_for_message(&mut self, of: &Ty, what: &str, at: Span, (scope, owner): (Rc<Scope>, usize)) {
        let Some(signature) = self.template("Error") else { return };
        let error = self.fresh(at);
        let failure = |of: Ty| mk(TyKind::Ctor(Rc::from("Err"), vec![of]), at);
        let bound = self.s.when(&failure(error.clone()), &[self.s.op(&failure(mk(TyKind::Any, at)), true)]);
        if self.s.constrain(of, &bound).is_err() {
            return;
        }
        let ty = subst(&signature, std::slice::from_ref(&error));
        let need = Need { name: Rc::from("E"), ty, written: Some(Written { name: Rc::from("Error"), args: vec![(error, false)] }), from: None };
        // It is `Pure`, like a `Try`.
        let slot = self.require_in(need, at, &Rc::from(what), scope, owner, Vec::new(), Vec::new());
        let r = self.implicits.requirements.last_mut().expect("just added");
        (r.native, r.optional) = (true, true);
        self.implicits.uses.insert(at, vec![slot]);
    }

    /// Decides what was asked for last, if its types say enough. Otherwise it waits.
    pub(super) fn decide_last(&mut self) {
        let r = self.implicits.requirements.pop().expect("just asked for");
        let around = Settling { name: "", span: r.at, unmet: Unmet::Defer, ty: unknown() };
        let more = self.implicits.requirements.len();
        self.implicits.reached = None;
        if !self.decide(&r, &[around], false) {
            self.implicits.requirements.insert(more, r);
        }
    }

    /// `require`, for an operator.
    pub(super) fn require_native(&mut self, need: Need, at: Span, what: &str, compared: Option<(Ty, Ty)>) {
        let slot = self.native_slot(need, at, what, compared);
        self.implicits.uses.insert(at, vec![slot]);
    }

    fn native_slot(&mut self, need: Need, at: Span, what: &str, compared: Option<(Ty, Ty)>) -> usize {
        let slot = self.require(need, at, &Rc::from(what));
        let r = self.implicits.requirements.last_mut().expect("just added");
        (r.native, r.compared) = (true, compared);
        slot
    }

    #[allow(clippy::too_many_arguments)]
    fn require_in(&mut self, need: Need, at: Span, what: &Rc<str>, scope: Rc<Scope>, owner: usize, without: Vec<Rc<Candidate>>, carried: Carried) -> usize {
        let slot = self.new_slot(Slot::Open);
        self.implicits.requirements.push(Requirement { need, at, what: what.clone(), carried, scope, slot, owner, without, native: false, optional: false, compared: None });
        slot
    }

    fn new_slot(&mut self, s: Slot) -> usize {
        self.implicits.slots.push(s);
        self.implicits.slots.len() - 1
    }

    /// `f.{a}`, `f.{S = a}`.
    pub(super) fn infer_implicit_app(&mut self, target: &Expr, args: &[ImplicitArg], sp: Span) -> Ty {
        let errors = self.diags.len();
        let outer = self.implicits.explicit.replace(sp);
        let t = self.infer_raw(target);
        self.implicits.explicit = outer;
        let what = what_takes(target);
        let TyKind::Needs(needs, rest) = &t.kind else {
            for a in args {
                self.infer(&arg_value(a));
            }
            if self.diags.len() == errors {
                let known = !matches!(t.kind, TyKind::Unknown | TyKind::Var(_));
                let shown = self.s.display(&t, true);
                let d = Diagnostic::error("$unknownImplicit", format!("`{what}` takes no implicit arguments"), sp);
                self.diags.push(match known {
                    true => d.with_label(format!("this is `{shown}`")),
                    false => d.with_label("nothing here says that it takes any").with_help("write its type, as in `.{S: Showable 'T} -> …`"),
                });
            }
            return unknown();
        };
        let takes: Vec<String> = needs.iter().map(|n| self.shown_need(n)).collect();
        let mut given: Vec<Option<usize>> = vec![None; needs.len()];
        let mut next = 0;
        for (i, a) in args.iter().enumerate() {
            let value = arg_value(a);
            let (place, name) = match a {
                ImplicitArg::Positional(_) => {
                    next += 1;
                    (Some(next - 1).filter(|k| *k < needs.len()), None)
                }
                ImplicitArg::Named { name, .. } => (needs.iter().position(|n| *n.name == *name.name), Some(name.clone())),
                ImplicitArg::Pun(path, _) => {
                    let name = path.last().expect("a pun has a name");
                    (needs.iter().position(|n| *n.name == *name.name), Some(name.clone()))
                }
            };
            let Some(k) = place.filter(|k| given[*k].is_none()) else {
                self.infer(&value);
                self.wrong_argument(&what, needs, &takes, name.as_ref(), place, value.span);
                continue;
            };
            let want = &needs[k].ty;
            let found = self.infer_literal_as(&value, Some(want));
            self.check_literal_ops(&value, want);
            if matches!(found.kind, TyKind::Prim(_) | TyKind::AtomLit(_)) {
                // What the signature is for isn't known yet, so its members would say `Void`.
                let found = self.s.display(&found, true);
                self.diags.push(
                    Diagnostic::error("$typeMismatch", format!("`{}` takes a module", needs[k].name), value.span)
                        .with_label(format!("expected `{}`, found `{found}`", takes[k])),
                );
                given[k] = Some(self.new_slot(Slot::Given(i)));
                continue;
            }
            self.check_value(&value, &found, want, Ctx::Arg(None, k));
            given[k] = Some(self.new_slot(Slot::Given(i)));
        }
        let mut slots = Vec::new();
        for (n, slot) in needs.iter().zip(given) {
            slots.push(slot.unwrap_or_else(|| self.require(n.clone(), sp, &what)));
        }
        self.implicits.uses.insert(sp, slots);
        rest.clone()
    }

    fn wrong_argument(&mut self, what: &str, needs: &[Need], takes: &[String], name: Option<&Ident>, twice: Option<usize>, span: Span) {
        let takes: Vec<String> = needs.iter().zip(takes).map(|(n, t)| format!("`{}: {t}`", n.name)).collect();
        let list = takes.join(" and ");
        let d = match (name, twice) {
            (Some(id), Some(_)) => Diagnostic::error("$unknownImplicit", format!("`{}` is given twice", id.name), id.span).with_label("given again here"),
            (Some(id), None) => {
                let d = Diagnostic::error("$unknownImplicit", format!("`{what}` has no implicit parameter `{}`", id.name), id.span);
                let d = d.with_label(format!("it takes {list}"));
                match closest_match(&id.name, needs.iter().map(|n| &*n.name)).map(str::to_string) {
                    Some(best) => d.with_suggestion(id.span, best.clone(), format!("did you mean `{best}`?")),
                    None => d,
                }
            }
            (None, Some(k)) => Diagnostic::error("$unknownImplicit", format!("`{}` is given twice", needs[k].name), span).with_label("given again here"),
            (None, None) => {
                let n = needs.len();
                let plural = if n == 1 { "argument" } else { "arguments" };
                Diagnostic::error("$unknownImplicit", format!("`{what}` takes {n} implicit {plural}"), span)
                    .with_label("one too many")
                    .with_note(format!("it takes {list}"))
            }
        };
        self.diags.push(d);
    }

    /// What a function that is passed as a parameter of type `t` is given implicitly.
    pub(super) fn needs_given_to(&self, t: &Ty) -> Vec<Need> {
        if !self.implicits.taken_as_argument {
            return Vec::new();
        }
        let bounds = match t.kind {
            TyKind::Var(v) => self.flows_to(v).1,
            _ => vec![t.clone()],
        };
        bounds.iter().find_map(|b| if let TyKind::Needs(ns, _) = &b.kind { Some(ns.to_vec()) } else { None }).unwrap_or_default()
    }

    /// Infers something that goes where a function of implicit arguments is expected: they are
    /// candidates in it.
    pub(super) fn infer_receiving(&mut self, e: &Expr, needs: &[Need]) -> Ty {
        let inner = unwrap_parens(e);
        if matches!(&inner.kind, ExprKind::Lambda { implicits, .. } if !implicits.is_empty()) {
            let t = self.infer_raw(inner);
            return t;
        }
        let outer = self.implicit_scope();
        self.enter_function(false);
        self.push();
        let keys = self.receive(needs, e.span, self.scopes.len());
        let t = self.infer_literal(e);
        self.pop();
        let holds = self.leave_function();
        self.leave_scope(outer);
        self.facts.receives.insert(e.span, keys);
        holding(&needing(t, needs.to_vec()), holds)
    }

    // ---- Functions inside their own definition -------------------------------------------

    pub(super) fn enter_recursive(&mut self, types: Vec<Ty>) -> usize {
        let added_outside = std::mem::take(&mut self.implicits.added);
        self.implicits.recursive.push(Recursive { types, uses: Vec::new(), added_outside });
        self.implicits.requirements.len()
    }

    /// Notes that a name with the type `t` is used at `at`, if it is being defined.
    pub(super) fn note_own_use(&mut self, t: &Ty, name: &str, at: Span, depth: usize) {
        let at = self.implicits.explicit.unwrap_or(at);
        let innermost = self.implicits.recursive.len();
        if !self.implicits.recursive.iter().any(|r| r.types.iter().any(|x| Rc::ptr_eq(x, t))) {
            return;
        }
        let carried = self.carry_own(name, at, depth);
        for (i, r) in self.implicits.recursive.iter_mut().enumerate().rev() {
            if let Some(of) = r.types.iter().position(|x| Rc::ptr_eq(x, t)) {
                // From inside a local function, the use belongs to the definition around it.
                let owner = if i + 1 == innermost { self.implicits.owner } else { usize::MAX };
                r.uses.push(OwnUse { at, scope: self.implicits.scope.clone(), owner, of, carried });
                return;
            }
        }
    }

    /// Runs `f` for the definition `owner` of the ones being inferred together.
    pub(super) fn owned<T>(&mut self, owner: usize, f: impl FnOnce(&mut Self) -> T) -> T {
        let outer = std::mem::replace(&mut self.implicits.owner, owner);
        let defining = std::mem::replace(&mut self.defining, owner);
        let explicit = self.implicits.explicit.take();
        let r = f(self);
        self.implicits.owner = outer;
        self.defining = defining;
        self.implicits.explicit = explicit;
        r
    }

    // ---- Deciding ------------------------------------------------------------------------

    /// Decides the requirements since `from` whose types are known.
    pub(super) fn settle_known(&mut self, from: usize, groups: &[Settling<'_>]) {
        self.implicits.reached = None;
        self.settle_more(from, groups);
    }

    fn settle_more(&mut self, from: usize, groups: &[Settling<'_>]) {
        if self.implicits.requirements.len() == from {
            return;
        }
        loop {
            let mut waiting = self.implicits.requirements.split_off(from);
            // An operator that can't ask for a module may be what says that something is a number.
            let asks = |r: &Requirement| matches!(groups.get(r.owner).unwrap_or(&groups[0]).unmet, Unmet::Forward | Unmet::Defer);
            waiting.sort_by_key(|r| !(r.native && !asks(r) && self.operands(&r.need.ty).is_some()));
            let mut progress = false;
            // What modules that aren't chosen yet will say gets to these.
            let mut awaited: Vec<(usize, Vec<VarId>)> = Vec::new();
            if waiting.len() > 1 {
                for r in &waiting {
                    let gets = self.said_vars(&r.need.ty).into_iter().flat_map(|v| self.flows_to(v).0).collect::<Vec<_>>();
                    awaited.extend((!gets.is_empty()).then_some((r.slot, gets)));
                }
            }
            for r in waiting {
                self.implicits.awaited = awaited.iter().filter(|(slot, _)| *slot != r.slot).flat_map(|(_, vs)| vs.iter().copied()).collect();
                match self.decide(&r, groups, false) {
                    true => {
                        progress = true;
                        awaited.retain(|(slot, _)| *slot != r.slot);
                    }
                    false => self.implicits.requirements.push(r),
                }
            }
            self.implicits.awaited.clear();
            if !progress {
                return;
            }
        }
    }

    /// Decides the requirements since `from`, and returns the parameters that the `Forward` ones
    /// of `groups` get for what isn't found.
    pub(super) fn settle(&mut self, from: usize, groups: &[Settling<'_>]) -> Vec<Need> {
        let recursive = self.implicits.recursive.pop().expect("`enter_recursive` was called");
        if self.implicits.requirements.len() == from && self.implicits.added.is_empty() {
            self.implicits.added = recursive.added_outside;
            return Vec::new();
        }
        let mut deferred = Vec::new();
        self.implicits.reached = None;
        self.settle_all(from, groups, &mut deferred);
        // The functions pass on to each other what they take.
        let mut passed = 0;
        while passed < self.implicits.added.len() {
            let (need, _) = self.implicits.added[passed].clone();
            for u in recursive.uses.iter().filter(|u| groups[u.of].unmet == Unmet::Forward) {
                let owner = if u.owner == usize::MAX { 0 } else { u.owner };
                let what = Rc::from(shown_name(groups[u.of].name));
                let slot = self.require_in(need.clone(), u.at, &what, u.scope.clone(), owner, Vec::new(), u.carried.clone());
                self.implicits.uses.entry(u.at).or_default().push(slot);
            }
            self.settle_all(from, groups, &mut deferred);
            passed += 1;
        }
        self.implicits.requirements.extend(deferred);
        let added = std::mem::replace(&mut self.implicits.added, recursive.added_outside);
        if !added.is_empty() {
            let keys: Vec<String> = added.iter().map(|(_, c)| c.key.to_string()).collect();
            for g in groups.iter().filter(|g| g.unmet == Unmet::Forward) {
                self.facts.forwarded.insert(g.span, keys.clone());
            }
        }
        added.into_iter().map(|(n, _)| n).collect()
    }

    fn settle_all(&mut self, from: usize, groups: &[Settling<'_>], deferred: &mut Vec<Requirement>) {
        self.settle_more(from, groups);
        while self.implicits.requirements.len() > from {
            // What has no values takes any module, so it waits for what the others say about it.
            let mut waiting = self.implicits.requirements[from..].iter();
            let next = waiting.position(|r| !self.is_for_nothing(&r.need)).unwrap_or(0);
            let r = self.implicits.requirements.remove(from + next);
            if !self.decide(&r, groups, true) {
                // It can't be generic: the function around it has one module for all uses.
                self.s.lower_level(&r.need.ty, self.s.level - 1);
                r.carried.iter().for_each(|(_, t)| self.s.lower_level(t, self.s.level - 1));
                deferred.push(r);
            }
            self.settle_more(from, groups);
        }
    }

    /// Decides one requirement. `false` if it has to wait: for its type if it isn't forced, or for
    /// the function around it.
    fn decide(&mut self, r: &Requirement, groups: &[Settling<'_>], force: bool) -> bool {
        let g = groups.get(r.owner).unwrap_or(&groups[0]);
        let is_try = r.native && matches!(self.subject(&r.need.ty), Some(("Try", _)));
        if let Some((a, b)) = &r.compared {
            let mut vars = Vec::new();
            vars_in(a, &mut vars);
            vars_in(b, &mut vars);
            if !self.waits_for_failures(&vars) && vars.into_iter().all(|v| self.is_settled(v)) && self.never_equal(a, b, r.at, &r.what) {
                return true;
            }
        }
        let saved = self.s.save();
        let determined = self.assume_generic(&r.need.ty, g);
        if g.unmet == Unmet::Refuse && !determined && self.is_about_outside(&r.need.ty) {
            self.s.restore(saved);
            return false;
        }
        let found = match determined || force && g.unmet != Unmet::Defer {
            true => {
                self.implicits.trials = 0;
                self.implicits.endless = false;
                self.implicits.inexact = None;
                self.implicits.mixed = false;
                self.implicits.lacking = None;
                self.implicits.root = match g.unmet {
                    Unmet::Root => Root::Everything,
                    Unmet::Value => Root::Stops,
                    _ => Root::Nothing,
                };
                let goal = if r.without.is_empty() { String::new() } else { self.s.display_need(&r.need) };
                let mut path = r.without.iter().map(|c| Step { goal: goal.clone(), trying: Some(c.clone()) }).collect();
                Some(self.search(&r.need, r, &mut path))
            }
            false => None,
        };
        let endless = self.implicits.endless || self.implicits.trials > MAX_TRIALS;
        self.s.restore(saved);
        if r.optional && (found.is_some() || force) {
            let found = found.unwrap_or(Found::Nothing);
            match found {
                Found::One(choice) => self.use_choice(&choice, r),
                Found::Several(cs) => self.report_ambiguous(r, &cs, determined),
                _ if g.unmet == Unmet::Defer && !force => return false,
                _ => self.implicits.slots[r.slot] = Slot::Native(Evidence::Native),
            }
            return true;
        }
        let Some(found) = found else { return false };
        match found {
            Found::One(choice) => self.use_choice(&choice, r),
            Found::Several(cs) => self.report_ambiguous(r, &cs, determined),
            // What is missing is decided on its own.
            Found::Partly(choice) if !endless => self.use_choice(&choice, r),
            _ => match g.unmet {
                // How a type fails is known where the operator is written.
                Unmet::Forward if is_try => self.report_unresolved(r, g, endless || !r.without.is_empty()),
                Unmet::Forward => self.forward(r, g),
                Unmet::Refuse | Unmet::Value | Unmet::Root if r.native && self.combine_as_built_in(&r.need, &r.what, r.at) => {
                    let slot = self.new_slot(Slot::Native(Evidence::Native));
                    self.implicits.slots[r.slot] = self.implicits.slots[slot].clone();
                }
                // What the function around it takes isn't known yet.
                Unmet::Refuse if self.is_about_outside(&r.need.ty) => return false,
                Unmet::Refuse | Unmet::Value | Unmet::Root => self.report_unresolved(r, g, endless || !r.without.is_empty()),
                Unmet::Defer => return false,
            },
        }
        true
    }

    fn use_choice(&mut self, choice: &Choice, r: &Requirement) {
        if let (Choice::Use(c, _), Some((d, DerivedPart { what: None, .. }))) = (choice, self.derived_part(r.at)) {
            if !c.derived {
                let diag = Diagnostic::error("$cannotDerive", format!("`Hash` can't be derived for `{}`", d.ty), d.at)
                    .with_label("its `Eq` isn't derived")
                    .with_secondary(c.span, "this one may say that values with different hashes are equal")
                    .with_help("derive both, or write both");
                self.push_once(diag);
            }
        }
        if let Choice::Native(_) = choice {
            self.combined(&r.need, &r.scope);
        }
        let slot = self.use_module(choice, &r.need, r);
        if !r.carried.is_empty() {
            match choice {
                Choice::Use(c, _) => {
                    let t = self.instance(c, r.at).expect("it was tried");
                    self.carries(r, split_needs(&t).1, c.depth);
                }
                _ => self.carries(r, &r.need.ty, 0),
            }
        }
        self.implicits.slots[r.slot] = self.implicits.slots[slot].clone();
    }

    /// Adds a parameter to the functions being decided.
    fn forward(&mut self, r: &Requirement, g: &Settling<'_>) {
        let key = self.new_key("need");
        let taken: Vec<Rc<str>> = split_needs(&g.ty).0.iter().chain(self.implicits.added.iter().map(|(n, _)| n)).map(|n| n.name.clone()).collect();
        let mut name = r.need.name.clone();
        let mut n = 2;
        while taken.contains(&name) {
            name = Rc::from(format!("{}{n}", r.need.name));
            n += 1;
        }
        let mut need = r.need.clone();
        if r.native {
            need.ty = self.whole_signature(&need);
        }
        // Callers choose its types too.
        for (v, member) in member_vars(&need.ty) {
            self.implicits.generic.push(v);
            self.implicits.written_vars.insert(v, Rc::from(format!("{name}.{member}")));
        }
        let from = Forwarded { by: Rc::from(shown_name(g.name)), at: r.at, what: r.what.clone(), from: r.need.from.clone() };
        let need = Need { name, from: Some(Rc::new(from)), ..need };
        let depth = self.scopes.len() + 1;
        let c = candidate(key.clone(), r.at, Some(Scheme::Mono(need.ty.clone())), depth);
        self.carries(r, &need.ty, depth);
        self.implicits.slots[r.slot] = Slot::Name(Rc::from(key), Vec::new());
        self.implicits.added.push((need, c));
    }

    // ---- Searching -----------------------------------------------------------------------

    /// Stands in for the types that callers choose, so that no candidate chooses them. Returns
    /// whether something is known about every variable of `need`.
    fn assume_generic(&mut self, need: &Ty, g: &Settling<'_>) -> bool {
        let mut own = Vec::new();
        vars_in(need, &mut own);
        // The module says what its types are.
        let says = self.said_vars(need);
        own.retain(|v| !says.contains(v));
        if self.waits_for_failures(&own) {
            return false;
        }
        if own.iter().all(|v| self.is_settled(*v)) {
            return true;
        }
        self.implicits.reached = None;
        // A function that is returned can be given anything too.
        let given = self.implicits.given.len();
        if g.unmet != Unmet::Defer && own.iter().any(|v| !self.s.has_values(&mk(TyKind::Var(*v), DUMMY))) {
            let inputs = self.s.input_vars(&g.ty);
            self.implicits.given.extend(inputs);
        }
        self.assume_callers();
        self.implicits.forget(self.implicits.generic.len(), given);
        // What only the result says is up to the caller too.
        let mut results = Vec::new();
        if g.unmet == Unmet::Forward {
            vars_in(&g.ty, &mut results);
            // `'F` in the `'F Int` that comes out of it.
            let mut i = 0;
            while i < results.len() {
                for l in &self.s.vars[results[i].0 as usize].lower {
                    vars_in(l, &mut results);
                }
                i += 1;
            }
        }
        let mut all = own;
        let mut known = true;
        let mut i = 0;
        while i < all.len() {
            let v = all[i];
            i += 1;
            if self.implicits.awaited.contains(&v) {
                return false;
            }
            let state = &self.s.vars[v.0 as usize];
            let mut more = Vec::new();
            state.lower.iter().for_each(|l| vars_in(l, &mut more));
            for w in more {
                if !all.contains(&w) && !says.contains(&w) {
                    all.push(w);
                }
            }
            let var = mk(TyKind::Var(v), DUMMY);
            if self.s.has_values(&var) {
                continue;
            }
            let (reached, bounds) = self.flows_to(v);
            if !bounds.is_empty() {
                // Nothing gets here, or not yet. What does can only be one of these.
                if let Some(t) = self.known_bound(&bounds) {
                    self.s.assume(v, &t, true);
                }
                continue;
            }
            if reached.iter().any(|w| results.contains(w)) {
                let t = self.s.skolem("T", DUMMY);
                self.s.assume(v, &t, false);
                continue;
            }
            known = false;
        }
        known
    }

    /// Whether `t` is open only because of what a function around this one takes.
    fn is_about_outside(&self, t: &Ty) -> bool {
        let mut from = Vec::new();
        vars_in(t, &mut from);
        let (mut i, mut found) = (0, false);
        while i < from.len() {
            let v = from[i];
            i += 1;
            let state = &self.s.vars[v.0 as usize];
            if state.level < self.s.level {
                // Nothing is around the ones at the top of a file.
                found |= state.level > 0;
                continue;
            }
            // The callers of this one choose it, unless its type is written.
            if self.implicits.written_vars.contains_key(&v) || state.lower.is_empty() && self.known_bound(&self.flows_to(v).1).is_none() {
                return false;
            }
            state.lower.iter().for_each(|l| vars_in(l, &mut from));
        }
        found
    }

    /// Whether something that a `?` gives may get to `vars`, and that `?` isn't decided yet.
    fn waits_for_failures(&self, vars: &[VarId]) -> bool {
        let undecided = self.undecided_results();
        if undecided.is_empty() {
            return false;
        }
        let mut from = vars.to_vec();
        let mut i = 0;
        while i < from.len() {
            let mut more = Vec::new();
            self.s.vars[from[i].0 as usize].lower.iter().for_each(|l| vars_in(l, &mut more));
            more.retain(|w| !from.contains(w));
            from.extend(more);
            i += 1;
        }
        undecided.into_iter().any(|v| self.flows_to(v).0.iter().any(|w| from.contains(w)))
    }

    /// Whether nothing that is still open can change what `v` is.
    fn is_settled(&mut self, v: VarId) -> bool {
        let (mut seen, mut known, mut i) = (vec![v], false, 0);
        while i < seen.len() {
            if self.implicits.awaited.contains(&seen[i]) || self.implicits.generic.contains(&seen[i]) || self.implicits.given.contains(&seen[i]) {
                return false;
            }
            for l in &self.s.vars[seen[i].0 as usize].lower {
                match l.kind {
                    TyKind::Var(w) => {
                        if !seen.contains(&w) {
                            seen.push(w);
                        }
                    }
                    _ if l.has(Has::VAR) || matches!(l.kind, TyKind::Unknown) => return false,
                    _ => known = true,
                }
            }
            i += 1;
        }
        if !known {
            return false;
        }
        if self.implicits.reached.is_none() {
            let mut reach = std::mem::take(&mut self.implicits.may_reach);
            self.catch_up(&mut reach, true, [&self.implicits.generic, &self.implicits.given]);
            self.s.grown.shortest[1] = usize::MAX;
            let settled = !seen.iter().any(|v| reach.seen.contains(v));
            self.implicits.may_reach = reach;
            if settled {
                debug_assert!(!self.callers_reach().iter().any(|v| seen.contains(v)));
                return true;
            }
        }
        // Deciding what is settled doesn't change what callers reach.
        let reached = self.implicits.reached.take().unwrap_or_else(|| self.callers_reach());
        let settled = !seen.iter().any(|v| reached.contains(v));
        self.implicits.reached = Some(reached);
        settled
    }

    /// The variables that `assume_callers` would say something about. Only the variable that a
    /// value comes from may know where it goes.
    fn callers_reach(&self) -> HashSet<VarId> {
        let generic = self.implicits.generic.iter().map(|v| (*v, true));
        let mut work: Vec<(VarId, bool)> = generic.chain(self.implicits.given.iter().map(|v| (*v, false))).collect();
        let (mut seen, mut chosen) = (HashSet::default(), HashSet::default());
        while let Some((v, by_callers)) = work.pop() {
            let new = seen.insert(v);
            if chosen.contains(&v) || !new && !by_callers {
                continue;
            }
            let by_callers = by_callers || !self.s.has_values(&mk(TyKind::Var(v), DUMMY));
            if by_callers {
                chosen.insert(v);
            }
            work.extend(self.s.as_pure(v).map(|w| (w, by_callers)));
            for u in &self.s.vars[v.0 as usize].upper {
                let mut u = u;
                while let TyKind::When(b, _) | TyKind::Filter(b, _) = &u.kind {
                    u = b;
                }
                if let TyKind::Var(w) = u.kind {
                    work.push((w, by_callers));
                } else if let TyKind::Union(ms) = &u.kind {
                    work.extend(ms.iter().filter_map(|m| if let TyKind::Var(w) = m.kind { Some((w, by_callers)) } else { None }));
                } else {
                    let mut inside = Vec::new();
                    outputs_in(u, &mut inside);
                    work.extend(inside.into_iter().map(|w| (w, false)));
                }
            }
        }
        chosen
    }

    /// Gives every type variable that callers choose a type of its own.
    fn assume_callers(&mut self) {
        self.implicits.stands_for.clear();
        let mut seen: HashSet<VarId> = HashSet::default();
        let mut work: Vec<(VarId, bool)> = self.implicits.generic.iter().map(|v| (*v, true)).collect();
        work.sort_by_key(|(v, _)| !self.implicits.written_vars.contains_key(v));
        // A parameter `(x: 'A)` is an `'A`.
        let mut written: HashMap<VarId, Ty> = HashMap::default();
        work.extend(self.implicits.given.iter().map(|v| (*v, false)));
        let mut i = 0;
        while i < work.len() {
            let (v, always) = work[i];
            i += 1;
            if !seen.insert(v) {
                continue;
            }
            let var = mk(TyKind::Var(v), DUMMY);
            let (reached, mut bounds) = self.flows_to(v);
            bounds.extend(self.met_number(&reached));
            if always || !self.s.has_values(&var) {
                let t = match self.known_bound(&bounds) {
                    Some(t) => t,
                    None => match reached.iter().find_map(|w| written.get(w)) {
                        Some(t) => t.clone(),
                        None => {
                            let t = self.stand_in(v);
                            self.implicits.stands_for.push((t.clone(), v));
                            t
                        }
                    },
                };
                if self.implicits.written_vars.contains_key(&v) {
                    written.insert(v, t.clone());
                }
                reached.iter().for_each(|w| self.s.assume(*w, &t, true));
            }
            for b in &bounds {
                let mut inside = Vec::new();
                outputs_in(b, &mut inside);
                work.extend(inside.into_iter().map(|w| (w, false)));
            }
        }
    }

    /// A type that is nothing else, called as the source calls `v`.
    fn stand_in(&mut self, v: VarId) -> Ty {
        let written = self.implicits.written_vars.get(&v).cloned();
        let name = written.unwrap_or_else(|| {
            let mut free = [true; 26];
            for n in self.implicits.written_vars.values() {
                if let [c @ b'A'..=b'Z'] = n.as_bytes() {
                    free[usize::from(c - b'A')] = false;
                }
            }
            let letters: Vec<char> = ('A'..='Z').zip(free).filter(|(_, free)| *free).map(|(c, _)| c).collect();
            let n = letters.get(self.implicits.stand_ins as usize % letters.len().max(1)).copied().unwrap_or('A').to_string().into();
            self.implicits.stand_ins += 1;
            n
        });
        self.s.skolem(&name, DUMMY)
    }

    /// `Showable 'A` for a message, where nothing may be known about `'A`.
    fn shown_need(&mut self, need: &Need) -> String {
        let saved = self.s.save();
        self.implicits.stand_ins = 0;
        self.assume_callers();
        let mut vars = Vec::new();
        vars_in(&need.ty, &mut vars);
        for v in vars {
            let state = &self.s.vars[v.0 as usize];
            if state.lower.is_empty() && self.flows_to(v).1.is_empty() {
                let t = self.stand_in(v);
                self.s.assume(v, &t, true);
                self.s.assume(v, &t, false);
            }
        }
        let shown = self.s.display_need(need);
        self.s.restore(saved);
        shown
    }

    /// The variables that values of `v` go to as they are, `v` first, and the types that they have
    /// to fit.
    pub(super) fn flows_to(&self, v: VarId) -> (Vec<VarId>, Vec<Ty>) {
        let (mut reached, mut bounds) = (vec![v], Vec::new());
        let mut i = 0;
        while i < reached.len() {
            for w in self.s.as_pure(reached[i]) {
                if !reached.contains(&w) {
                    reached.push(w);
                }
            }
            let mut work: Vec<&Ty> = self.s.vars[reached[i].0 as usize].upper.iter().collect();
            while let Some(u) = work.pop() {
                match &u.kind {
                    TyKind::Var(w) => {
                        if !reached.contains(w) {
                            reached.push(*w);
                        }
                    }
                    TyKind::When(b, _) | TyKind::Filter(b, _) => work.push(b),
                    TyKind::Union(ms) => {
                        work.extend(ms.iter().filter(|m| matches!(m.kind, TyKind::Var(_))));
                        bounds.push(u.clone());
                    }
                    TyKind::Unknown | TyKind::Any | TyKind::Pure => {}
                    _ => bounds.push(u.clone()),
                }
            }
            i += 1;
        }
        (reached, bounds)
    }

    /// The one type that all of `bounds` are about, if it says what a value is.
    fn known_bound(&self, bounds: &[Ty]) -> Option<Ty> {
        let says = |t: &Ty| !matches!(t.kind, TyKind::Prim(Prim::Number) | TyKind::Union(_) | TyKind::Inter(_) | TyKind::Forall(..));
        let first = bounds.iter().find(|b| says(b))?;
        bounds.iter().all(|b| self.s.is_sub(first, b)).then(|| first.clone())
    }

    ///
    /// A producer can need what it gives, as a handler that wraps another does. It isn't tried for
    /// that again, so the search goes on to what it wraps.
    fn search(&mut self, need: &Need, r: &Requirement, path: &mut Vec<Step>) -> Found {
        if path.len() >= MAX_DEPTH {
            self.implicits.endless = true;
            return Found::Nothing;
        }
        if self.is_for_nothing(need) {
            if r.native && path.is_empty() {
                return Found::One(Choice::Native(Evidence::Native));
            }
            let signature = self.subject(&need.ty).expect("it is for a type").0;
            return Found::One(Choice::Cases(Rc::new(Cases { signature, tests: Vec::new() }), Rc::from([]), Vec::new()));
        }
        let goal = if path.is_empty() { String::new() } else { self.s.display_need(need) };
        path.push(Step { goal, trying: None });
        // The ones of the innermost scope that has any, because they shadow the others.
        let mut partly = Vec::new();
        let mut scope = Some(r.scope.clone());
        let mut found = None;
        while let Some(s) = scope {
            let mut here = Vec::new();
            if r.native && path.len() == 1 && partly.is_empty() && Rc::ptr_eq(&s, &self.implicits.prelude) {
                let native = match self.subject(&need.ty) {
                    Some((signature, _)) if is_arithmetic(signature) => {
                        let (_, of) = self.operands(&need.ty).expect("it is for an operator");
                        self.combines(signature, &of, &r.scope).then_some(Evidence::Native)
                    }
                    Some(("Sequence", of)) => self.walks(&of, &r.scope).then_some(Evidence::Native),
                    Some((signature, of)) => self.native(signature, &of, &r.scope),
                    None => self.is_the_roots(need, &r.scope).then_some(Evidence::Native),
                };
                if let Some(native) = native {
                    path.pop();
                    return Found::One(Choice::Native(native));
                }
            }
            found = self.search_in(&s, need, r, path, &mut here);
            if partly.is_empty() {
                partly = here;
            }
            if found.is_some() {
                break;
            }
            scope = s.outer.clone();
        }
        if found.is_none() && partly.is_empty() {
            found = self.search_root(need, r, path);
        }
        if found.is_none() {
            let added: Vec<Rc<Candidate>> = self.implicits.added.iter().map(|(_, c)| c.clone()).collect();
            // They are for the same functions, so the first is as good as any.
            for c in added {
                if let Some((choice, true)) = self.try_candidate(&c, need, r, path) {
                    found = Some(Found::One(choice));
                    break;
                }
            }
        }
        if found.is_none() && partly.is_empty() {
            found = self.search_cases(need, r, path);
        }
        if found.is_none() && partly.is_empty() {
            found = self.search_around(need, r, path);
        }
        path.pop();
        found.unwrap_or_else(|| match partly.len() {
            1 => Found::Partly(partly.remove(0)),
            _ => Found::Nothing,
        })
    }

    /// The root, if what is being decided can use it for `need`.
    fn search_root(&mut self, need: &Need, r: &Requirement, path: &mut Vec<Step>) -> Option<Found> {
        match self.implicits.root {
            Root::Nothing => return None,
            Root::Stops if effect(&need.ty) != Some(Effect::Panics) => return None,
            _ => {}
        }
        let root = self.implicits.globals.get(ROOT)?.clone();
        match self.try_candidate(&root, need, r, path) {
            Some((choice, true)) => Some(Found::One(choice)),
            _ => None,
        }
    }

    /// Whether an effect ends at the root, with nothing in `scope` in between. No candidate of
    /// `scope` gives it.
    fn is_the_roots(&self, need: &Need, scope: &Rc<Scope>) -> bool {
        match effect(&need.ty) {
            Some(Effect::Panics) => self.implicits.root != Root::Nothing,
            Some(Effect::Writes) => self.implicits.root == Root::Everything && !self.has_terminal(scope),
            Some(Effect::Base) | None => false,
        }
    }

    /// Whether something in scope may be a `Terminal`, which the prelude's writers use.
    fn has_terminal(&self, scope: &Rc<Scope>) -> bool {
        let mut scope = Some(scope);
        while let Some(s) = scope.filter(|s| !Rc::ptr_eq(s, &self.implicits.prelude)) {
            let may_be = |c: &Rc<Candidate>| match &*c.scheme.borrow() {
                Some(Scheme::Mono(t) | Scheme::Poly { ty: t, .. }) => record(split_needs(t).1).is_none_or(|r| r.get("print").is_some()),
                None => true,
            };
            if s.own.iter().any(may_be) {
                return true;
            }
            scope = s.outer.as_ref();
        }
        false
    }

    /// Whether `c` is how the prelude does an effect with the root, and the root isn't here. Then the
    /// function asks for the effect, not for what this one way of doing it needs.
    fn waits_for_the_root(&self, c: &Candidate, need: &Need) -> bool {
        self.implicits.root != Root::Everything && c.span.file == PRELUDE_FILE && need.written.as_ref().is_some_and(|w| w.args.is_empty())
    }

    /// The candidates that `r` is in the definition of. What is outside comes before them, so
    /// `show_int: Showable Int = { show x = "<$(x)>" }` uses the one that it replaces.
    fn search_around(&mut self, need: &Need, r: &Requirement, path: &mut Vec<Step>) -> Option<Found> {
        let mut scope = Some(r.scope.clone());
        while let Some(s) = scope {
            for c in s.own.iter().filter(|c| c.is_around(r.at) && !c.hidden.get()) {
                if let Some((choice, true)) = self.try_candidate(c, need, r, path) {
                    return Some(Found::One(choice));
                }
            }
            scope = s.outer.clone();
        }
        None
    }

    /// Whether something else in scope may come before the prelude's modules for a type made of
    /// `heads`.
    pub(super) fn is_overridden(&self, signature: &'static str, heads: &[Head], scope: &Rc<Scope>) -> bool {
        let mut scope = Some(scope);
        while let Some(s) = scope.filter(|s| !Rc::ptr_eq(s, &self.implicits.prelude)) {
            for c in s.own.iter().filter(|c| !c.derived) {
                let known = c.scheme.borrow();
                let Some(Scheme::Mono(t) | Scheme::Poly { ty: t, .. }) = &*known else { return true };
                let module = split_needs(t).1;
                match self.subject(module) {
                    Some((of, _)) if of != signature => {}
                    Some((_, t)) => match self.head(&t) {
                        Some(h) if !heads.contains(&h) => {}
                        _ => return true,
                    },
                    None if record(module).is_some() => {}
                    None => return true,
                }
            }
            scope = s.outer.as_ref();
        }
        false
    }

    /// `is_overridden`, for an operator with operands that are all of the kind `of`.
    pub(super) fn is_combined_elsewhere(&self, signature: &'static str, of: &Head, scope: &Rc<Scope>) -> bool {
        let mut scope = Some(scope);
        while let Some(s) = scope.filter(|s| !Rc::ptr_eq(s, &self.implicits.prelude)) {
            for c in s.own.iter().filter(|c| !c.derived) {
                let known = c.scheme.borrow();
                let Some(Scheme::Mono(t) | Scheme::Poly { ty: t, .. }) = &*known else { return true };
                let module = split_needs(t).1;
                match self.operands(module) {
                    Some((s, types)) if s == signature && types.iter().all(|t| self.head(t).is_none_or(|h| h == *of)) => return true,
                    None if record(module).is_none() => return true,
                    _ => {}
                }
            }
            scope = s.outer.as_ref();
        }
        false
    }

    /// Whether `need` is for a type that no value has, like that of the items of `[]`.
    fn is_for_nothing(&self, need: &Need) -> bool {
        let nothing = |t: &Ty| matches!(t.kind, TyKind::Void) || self.holds_nothing(t);
        match self.operands(&need.ty) {
            Some((_, of)) => of.iter().any(nothing),
            None => self.subject(&need.ty).is_some_and(|(_, t)| nothing(&t)),
        }
    }

    /// Whether no value gets to the variable `t`, and nothing says what it is.
    pub(super) fn holds_nothing(&self, t: &Ty) -> bool {
        let of = if let TyKind::Filter(b, _) = &t.kind { b } else { t };
        matches!(of.kind, TyKind::Var(v) if !self.s.has_values(t) && self.flows_to(v).1.is_empty())
    }

    /// `said_vars`, without the type that the module is for: that `R` is `'T` in
    /// `Add 'T 'T & { R :: 'T }` doesn't say what `'T` is.
    fn said_vars(&self, need: &Ty) -> Vec<VarId> {
        let mut says = said_vars(need);
        let of = self.operands(need).map(|(_, of)| of).or_else(|| Some(vec![self.subject(need)?.1]));
        let mut about = Vec::new();
        of.iter().flatten().for_each(|t| vars_in(t, &mut about));
        says.retain(|v| !about.contains(v));
        says
    }

    /// The signature that an operator needs one member of.
    fn whole_signature(&mut self, need: &Need) -> Ty {
        let Some(Written { name, args }) = &need.written else { return need.ty.clone() };
        if effect(&need.ty).is_some() || is_arithmetic(name) || **name == *"Sequence" {
            return need.ty.clone();
        }
        match self.template(name) {
            Some(t) => subst(&t, &[args[0].0.clone()]),
            None => need.ty.clone(),
        }
    }

    /// The signature `name`, for its parameters.
    pub(super) fn template(&mut self, name: &str) -> Option<Ty> {
        if let Some(t) = self.implicits.templates.get(name) {
            return Some(t.clone());
        }
        let (params, body) = self.aliases.get(name).cloned()?;
        let t = applied_alias(self, name, &params, &body);
        self.implicits.templates.insert(name.to_string(), t.clone());
        Some(t)
    }

    /// Makes a module for a union out of those of its cases.
    fn search_cases(&mut self, need: &Need, r: &Requirement, path: &mut Vec<Step>) -> Option<Found> {
        let (signature, of) = self.subject(&need.ty)?;
        if matches!(signature, "Ord" | "Sequence" | "Try") || is_arithmetic(signature) {
            return None;
        }
        let cases = self.cases(&of)?;
        let name = need.written.as_ref().map_or_else(|| Rc::from(signature), |w| w.name.clone());
        let template = self.template(&name).filter(|_| need.written.as_ref().is_none_or(|w| w.args.len() == 1))?;
        let may_lack = r.optional && path.len() == 1;
        let mut tests = Vec::new();
        let mut needs = Vec::new();
        for (test, t) in cases {
            let written = Some(Written { name: name.clone(), args: vec![(t.clone(), false)] });
            needs.push(Need { name: need.name.clone(), ty: subst(&template, &[t]), written, from: None });
            tests.push(test);
        }
        let mut args = Vec::new();
        for n in &needs {
            match self.search(n, r, path) {
                Found::One(choice) => {
                    self.use_module(&choice, n, r);
                    args.push(choice);
                }
                // The others still have their messages.
                _ if may_lack => args.push(Choice::Native(Evidence::Shown)),
                _ => {
                    self.implicits.lacking = Some(self.s.display_need(n));
                    return None;
                }
            }
        }
        if may_lack && args.iter().all(|a| matches!(a, Choice::Native(_))) {
            return None;
        }
        Some(Found::One(Choice::Cases(Rc::new(Cases { signature, tests }), Rc::from(needs), args)))
    }

    /// The cases of a union, each with its run-time test. The constructors of one `::=` are one
    /// case, and so are all atoms.
    fn cases(&mut self, of: &Ty) -> Option<Vec<(TypeExpr, Ty)>> {
        let mut groups: Vec<(String, TypeExpr, Vec<Ty>)> = Vec::new();
        let (mut modules, mut others): (Vec<Vec<Ty>>, Vec<Ty>) = (Vec::new(), Vec::new());
        let any = || mk(TyKind::Any, DUMMY);
        let mut seen: Vec<Ty> = Vec::new();
        for t in self.s.sources(of) {
            if seen.iter().any(|s| Rc::ptr_eq(s, &t)) {
                continue;
            }
            seen.push(t.clone());
            let sum = match &t.kind {
                TyKind::Sum(n, args) => Some((n.clone(), args.len())),
                TyKind::Ctor(c, _) => self.s.sum_of(c).map(|s| { let takes = self.s.sums[&s].n_params as usize; (s, takes) }),
                _ => None,
            };
            let (key, test) = match (&t.kind, sum) {
                (TyKind::Unknown | TyKind::Any | TyKind::Void, _) => return None,
                (_, Some((n, takes))) => (n.to_string(), mk(TyKind::Sum(n, vec![any(); takes]), DUMMY)),
                (TyKind::Ctor(c, args), _) => (c.to_string(), mk(TyKind::Ctor(c.clone(), vec![any(); args.len()]), DUMMY)),
                (TyKind::Prim(Prim::Atom) | TyKind::AtomLit(_), _) => ("Atom".into(), prim(Prim::Atom, DUMMY)),
                (TyKind::Prim(p), _) => (p.name().to_string(), t.clone()),
                (TyKind::Tuple(xs), _) => (format!("({})", xs.len()), mk(TyKind::Tuple(vec![any(); xs.len()]), DUMMY)),
                _ => {
                    // What is assumed for a variable is gone when the module is used.
                    let var = self.implicits.stands_for.iter().find(|(s, _)| Rc::ptr_eq(s, &t)).map(|(_, v)| mk(TyKind::Var(*v), t.prov));
                    if !self.s.is_module(&t) {
                        others.push(var.unwrap_or(t));
                        continue;
                    }
                    match modules.iter_mut().find(|same| !self.apart(&same[0], &t) && self.same_fields(&same[0], &t, 0)) {
                        Some(same) => same.push(t),
                        None => modules.push(vec![t]),
                    }
                    continue;
                }
            };
            match groups.iter_mut().find(|g| g.0 == key) {
                Some(g) => g.2.push(t),
                None => groups.push((key, self.test_expr(&test, &[], DUMMY), vec![t])),
            }
        }
        if groups.len() + modules.len() + others.len() < 2 {
            return None;
        }
        let apart = modules.iter().enumerate().all(|(i, a)| modules[..i].iter().all(|b| self.apart(&a[0], &b[0])));
        if !apart || others.len() > 1 {
            self.implicits.mixed = true;
            return None;
        }
        let whole = |mut ts: Vec<Ty>| if ts.len() == 1 { ts.remove(0) } else { mk(TyKind::Union(ts), DUMMY) };
        let mut cases: Vec<(TypeExpr, Ty)> = groups.into_iter().map(|(_, test, ts)| (test, whole(ts))).collect();
        // Anything can be in what no test finds, so it comes last.
        for t in modules.into_iter().map(&whole).chain(others) {
            cases.push((self.test_expr(&self.s.testable(&t), &[], DUMMY), t));
        }
        cases.last_mut().expect("there are two").0 = self.test_expr(&any(), &[], DUMMY);
        Some(cases)
    }

    /// The candidates of a scope that may fit, in their order. The others are for other types.
    fn likely<'a>(&self, scope: &'a Scope, need: &Need) -> Vec<&'a Rc<Candidate>> {
        const FEW: usize = 8;
        let all = || scope.own.iter().collect();
        if scope.own.len() <= FEW {
            return all();
        }
        let Some((signature, of)) = self.subject(&need.ty) else { return all() };
        let sources = self.s.sources(&of);
        let Some(first) = sources.first() else { return all() };
        // A module fits what asks for some of its fields.
        let heads: Vec<Head> = match self.s.unfold(first).as_ref().or(Some(first)).and_then(record) {
            Some(r) => r.fields.iter().map(|f| Head::Module(f.name.clone())).collect(),
            None => match self.head(first) {
                Some(h) => vec![h],
                // Only what is for more than one type can be for a type that callers choose.
                None if matches!(first.kind, TyKind::Skolem(..) | TyKind::Applied(..)) => Vec::new(),
                None => return all(),
            },
        };
        let index = scope.index.get_or_init(|| self.index(&scope.own));
        let mut found: Vec<usize> = heads.into_iter().filter_map(|h| index.by_head.get(&(signature, h))).flatten().chain(&index.others).copied().collect();
        found.sort_unstable();
        found.into_iter().map(|i| &scope.own[i]).collect()
    }

    fn index(&self, own: &[Rc<Candidate>]) -> Index {
        let mut index = Index::default();
        for (i, c) in own.iter().enumerate() {
            let head = match &*c.scheme.borrow() {
                Some(Scheme::Mono(t) | Scheme::Poly { ty: t, .. }) => {
                    self.subject(split_needs(t).1).and_then(|(signature, of)| Some((signature, self.head(&of)?)))
                }
                None => None,
            };
            match head {
                Some(key) => index.by_head.entry(key).or_default().push(i),
                None => index.others.push(i),
            }
        }
        index
    }

    /// `None` for a type that others can be part of.
    pub(super) fn head(&self, t: &Ty) -> Option<Head> {
        Some(match &t.kind {
            TyKind::Prim(Prim::Atom) | TyKind::AtomLit(_) => Head::Atom,
            TyKind::Prim(Prim::Number) => return None,
            TyKind::Prim(p) => Head::Prim(*p),
            TyKind::Tuple(xs) => Head::Tuple(xs.len()),
            TyKind::Ctor(c, _) => Head::Named(self.s.sum_of(c).unwrap_or_else(|| c.clone())),
            TyKind::Sum(n, _) if !self.s.is_alias(n) => Head::Named(n.clone()),
            TyKind::Sum(..) => return self.head(&self.s.unfold(t)?),
            TyKind::Applied(..) => return self.head(&self.s.applied_now(t)?),
            TyKind::Module(r) => Head::Module(r.fields.iter().find(|f| !f.optional)?.name.clone()),
            _ => return None,
        })
    }

    /// Whether a test tells two modules apart.
    fn apart(&self, a: &Ty, b: &Ty) -> bool {
        matches!((record(a), record(b)), (Some(a), Some(b)) if self.s.told_apart(a, b))
    }

    fn search_in(&mut self, scope: &Scope, need: &Need, r: &Requirement, path: &mut Vec<Step>, partly: &mut Vec<Choice>) -> Option<Found> {
        let mut fits: Vec<(Rc<Candidate>, Choice)> = Vec::new();
        let tried = tried_for(path, &path[path.len() - 1].goal);
        let own = &scope.own;
        let row = match self.standard_try(need).filter(|_| std::ptr::eq(scope, &*self.implicits.prelude)) {
            // An operator only asks for what is in none of the prelude's rows.
            Some(_) if r.native && path.len() == 1 => Some(""),
            row => row,
        };
        // The same module registered twice in a scope is one candidate.
        let again = |c: &Rc<Candidate>| tried.iter().any(|t| Rc::ptr_eq(t, c) || t.id == c.id && own.iter().any(|o| Rc::ptr_eq(o, t))) || c.is_around(r.at);
        for c in self.likely(scope, need).into_iter().filter(|c| !again(c) && row.is_none_or(|row| *c.id == *row)) {
            if c.hidden.get() || c.after && c.span.file == r.at.file && r.at.start < c.span.end || fits.iter().any(|(f, _)| f.id == c.id) {
                continue;
            }
            match self.try_candidate(c, need, r, path) {
                Some((choice, true)) => fits.push((c.clone(), choice)),
                Some((choice, false)) => partly.push(choice),
                None => {}
            }
        }
        match fits.len() {
            0 => None,
            1 => Some(Found::One(fits.remove(0).1)),
            _ => Some(Found::Several(fits.into_iter().map(|(c, _)| c).collect())),
        }
    }

    /// Whether `c` can be the module for `need`, and what it uses itself. `false`: something that
    /// it needs isn't there.
    fn try_candidate(&mut self, c: &Rc<Candidate>, need: &Need, r: &Requirement, path: &mut Vec<Step>) -> Option<(Choice, bool)> {
        self.implicits.trials += 1;
        if self.implicits.trials > MAX_TRIALS {
            return None;
        }
        let existing = self.s.vars.len() as u32;
        let saved = self.s.save();
        let frozen = self.s.frozen.clone();
        let (slots, requirements) = (self.implicits.slots.len(), self.implicits.requirements.len());
        let step = path.len() - 1;
        path[step].trying = Some(c.clone());
        let result = self.instance(c, r.at).and_then(|t| {
            let mut vars = Vec::new();
            vars_in(&t, &mut vars);
            self.s.frozen.extend(vars.into_iter().filter(|v| v.0 < existing));
            let (needs, module) = split_needs(&t);
            if !needs.is_empty() && path[step].goal.is_empty() {
                path[step].goal = self.s.display_need(need);
            }
            if !self.fits(module, &need.ty) {
                return None;
            }
            if c.derived {
                if let (Some((_, of)), Some((_, asked))) = (self.subject(module), self.subject(&need.ty)) {
                    if !self.same_fields(&of, &asked, 0) {
                        if record(&of).is_none_or(|r| !r.fields.is_empty()) {
                            self.implicits.inexact = Some(c.span);
                        }
                        return None;
                    }
                }
            }
            let mut args = Vec::new();
            let mut complete = true;
            for n in needs {
                let choice = match self.search(n, r, path) {
                    Found::One(choice) => choice,
                    _ if self.waits_for_the_root(c, n) => return None,
                    _ => {
                        complete = false;
                        Choice::Missing(tried_for(path, &self.s.display_need(n)))
                    }
                };
                // The next ones may depend on it.
                self.use_module(&choice, n, r);
                args.push(choice);
            }
            // One of the next said what the type is after all.
            for (n, a) in needs.iter().zip(&mut args) {
                if matches!(a, Choice::Cases(c, ..) if c.tests.is_empty()) && !self.is_for_nothing(n) {
                    complete = false;
                    *a = Choice::Missing(Vec::new());
                }
            }
            Some((Choice::Use(c.clone(), args), complete))
        });
        path[step].trying = None;
        self.implicits.slots.truncate(slots);
        self.implicits.requirements.truncate(requirements);
        self.s.frozen = frozen;
        self.s.restore(saved);
        result
    }

    fn fits(&mut self, module: &Ty, need: &Ty) -> bool {
        let escaped = self.s.packages.escaped.len();
        let fits = self.s.constrain(module, need).is_ok();
        let stays = self.s.packages.escaped.len() == escaped;
        self.s.packages.escaped.truncate(escaped);
        fits && stays
    }

    /// The type of a candidate, for one use.
    fn instance(&mut self, c: &Candidate, at: Span) -> Option<Ty> {
        let scheme = c.scheme.borrow().clone()?;
        let t = match scheme {
            Scheme::Mono(t) => t,
            Scheme::Poly { level, compact, .. } => self.s.instantiate(&compact, level, self.s.level, at),
        };
        (!matches!(t.kind, TyKind::Unknown)).then(|| self.opened(&t))
    }

    /// Uses `choice` for `need`. What it is missing becomes a requirement.
    fn use_module(&mut self, choice: &Choice, need: &Need, r: &Requirement) -> usize {
        let (c, args) = match choice {
            Choice::Use(c, args) => (c, args),
            Choice::Cases(cases, needs, args) => {
                let slots = needs.iter().zip(args).map(|(n, a)| self.use_module(a, n, r)).collect();
                return self.new_slot(Slot::Cases(cases.clone(), slots));
            }
            Choice::Native(e) => return self.new_slot(Slot::Native(e.clone())),
            Choice::Missing(without) => return self.require_in(need.clone(), r.at, &r.what, r.scope.clone(), r.owner, without.clone(), r.carried.clone()),
        };
        let t = self.instance(c, r.at).expect("it was tried");
        let (needs, module) = split_needs(&t);
        // A parameter that two uses share takes all that callers give to both, or it wouldn't have
        // fit. For a module that only takes values, saying so again only makes its type larger.
        if !(self.subject(&need.ty).is_some_and(|(s, _)| !is_arithmetic(s)) && self.implicits.added.iter().any(|(_, a)| Rc::ptr_eq(a, c))) {
            self.fits(module, &need.ty);
        }
        let slots = needs.iter().zip(args).map(|(n, a)| self.use_module(a, n, r)).collect();
        self.new_slot(Slot::Name(c.key.clone(), slots))
    }

    // ---- Results -------------------------------------------------------------------------

    /// The definitions that are used as evidence.
    pub(super) fn used_candidates(&self) -> impl Iterator<Item = &str> {
        let used: HashSet<&str> = self.implicits.slots.iter().filter_map(|s| if let Slot::Name(key, _) = s { Some(&**key) } else { None }).collect();
        self.implicits.globals.iter().filter(move |(_, c)| used.contains(&*c.key)).map(|(n, _)| n.as_str())
    }

    /// Hands the evidence to `milo-hir`.
    pub(super) fn record_evidence(&mut self) {
        fn evidence(slots: &[Slot], i: usize) -> Option<Evidence> {
            match &slots[i] {
                Slot::Open => None,
                Slot::Given(i) => Some(Evidence::Given(*i)),
                Slot::Native(e) => Some(e.clone()),
                Slot::Name(key, args) => {
                    let args = args.iter().map(|a| evidence(slots, *a)).collect::<Option<_>>()?;
                    Some(Evidence::Name(key.to_string(), args))
                }
                Slot::Cases(cases, args) => {
                    let args = args.iter().map(|a| evidence(slots, *a)).collect::<Option<_>>()?;
                    Some(Evidence::Cases((**cases).clone(), args))
                }
            }
        }
        for (at, slots) in std::mem::take(&mut self.implicits.uses) {
            // What is open has been reported.
            if let Some(all) = slots.iter().map(|s| evidence(&self.implicits.slots, *s)).collect() {
                self.facts.evidence.insert(at, all);
            }
        }
    }

    /// Whether something is wrong with the expression that `r` is for, so its type says little.
    fn is_broken(&self, r: &Requirement) -> bool {
        let mut vars = Vec::new();
        vars_in(&r.need.ty, &mut vars);
        if vars.iter().any(|v| self.nameless.contains(v)) {
            return true;
        }
        self.diags.iter().any(|d| d.span.file == r.at.file && d.span.start <= r.at.start && r.at.end <= d.span.end)
    }

    fn report_ambiguous(&mut self, r: &Requirement, cs: &[Rc<Candidate>], determined: bool) {
        if self.is_broken(r) {
            return;
        }
        let shown = self.shown_need(&r.need);
        let title = match (determined, &r.need.written) {
            (false, Some(w)) => format!("nothing says which `{}` is needed here", w.name),
            _ => format!("more than one implicit fits `{}: {shown}`", r.need.name),
        };
        let mut d = Diagnostic::error("$ambiguousImplicit", title, r.at).with_label(format!("`{}` needs one", r.what));
        for c in cs.iter().take(3) {
            d = d.with_secondary(c.span, "this one fits");
        }
        d = self.with_chain(d, r);
        if !determined {
            d = d.with_help("write the type of the value, so that only one fits");
        }
        let named = cs.iter().find(|c| !c.id.contains(IMPLICIT));
        d = match named {
            Some(c) => d.with_help(format!("choose one, as in `{}.{{{}}}`, or register one of them in a narrower scope", r.what, shown_name(&c.id))),
            None => d.with_help("give one of them a name to choose it with `.{…}`, or register it in a narrower scope"),
        };
        self.push_once(d);
    }

    fn with_chain(&self, mut d: Diagnostic, r: &Requirement) -> Diagnostic {
        let mut from = r.need.from.as_ref();
        while let Some(f) = from {
            if f.at != r.at {
                d = d.with_secondary(f.at, format!("`{}` takes it because `{}` needs it here", f.by, f.what));
            }
            from = f.from.as_ref();
        }
        d
    }

    fn report_unresolved(&mut self, r: &Requirement, g: &Settling<'_>, endless: bool) {
        if self.is_broken(r) {
            return;
        }
        if let Some((_, of)) = self.operands(&r.need.ty).filter(|_| r.native) {
            if self.report_mixed_numbers(&of, r.at, &r.what) {
                return;
            }
        }
        let operands = self.operands(&r.need.ty).filter(|_| r.native);
        let shown = match &operands {
            // What the operator gives may go to the same place, which says nothing about them.
            Some((signature, of)) if of.iter().any(|t| self.written_name(t).is_some()) => {
                let of: Vec<String> = of.iter().map(|t| self.written_name(t).unwrap_or_else(|| self.s.display(t, true))).collect();
                format!("{signature} {}", of.join(" "))
            }
            _ => match self.subject(&r.need.ty) {
                // Not what else could go there.
                Some(("Sequence", of)) if self.written_name(&of).is_some() => format!("Sequence {}", self.written_name(&of).expect("just found")),
                Some(("Sequence", of)) if self.s.has_values(&of) => {
                    let of = self.s.display(&of, true);
                    if of.contains(' ') && !of.starts_with('{') { format!("Sequence ({of})") } else { format!("Sequence {of}") }
                }
                _ => self.shown_need(&r.need),
            },
        };
        if let Some((d, part)) = self.derived_part(r.at) {
            return self.report_underived(r, &d, &part, &shown);
        }
        let mut d = Diagnostic::error("$unresolvedImplicit", format!("no implicit gives `{}: {shown}`", r.need.name), r.at)
            .with_label(format!("`{}` needs it", r.what));
        if let Some(from) = self.implicits.walked.get(&r.at).copied() {
            let of = self.subject(&r.need.ty).expect("it is a `Sequence`").1;
            let sources = self.s.sources(&of);
            if !sources.is_empty() && !sources.iter().any(|t| matches!(t.kind, TyKind::Unknown | TyKind::Skolem(..) | TyKind::Inter(_) | TyKind::Filter(..))) {
                return self.report_not_walked(&of, &sources, from);
            }
            d.span = from;
        }
        d = self.with_chain(d, r);
        if endless {
            d = d.with_note("a candidate that fits needs the same thing again, or something larger, without an end");
        }
        let unknown_yet = self.unknown_candidates(r);
        if let Some(name) = unknown_yet {
            d = d.with_note(format!("the type of `{name}` isn't known here yet, so write it"));
        }
        let inexact = self.implicits.inexact;
        if let Some(at) = inexact {
            d = d.with_secondary(at, "a derived module is only for a type with exactly these fields");
        }
        if let Some(case) = self.implicits.lacking.take() {
            d = d.with_note(format!("this is a union, and nothing gives `{case}` for one of its cases"));
        }
        if let Some((signature, of)) = operands {
            let sources: Vec<Ty> = of.iter().flat_map(|t| self.s.sources(t)).collect();
            if of.iter().any(is_failure) || sources.iter().any(is_err) {
                self.push_once(d.with_help("unwrap it first: `?` passes the failure on, and `?? default` replaces it"));
                return;
            }
            let joins = |t: &Ty| matches!(self.head(t), Some(Head::Prim(Prim::String))) || matches!(self.head(t), Some(Head::Named(n)) if *n == *"List");
            if signature == "Add" && !sources.is_empty() && sources.iter().all(joins) {
                d = d.with_note("`<>` joins strings and lists");
            }
            if shown.contains('\'') && signature != "Neg" && g.unmet == Unmet::Refuse {
                let name = shown_name(g.name);
                self.push_once(d.with_help(format!("list what it needs, which also says the type of the result: `{name} .{{S: {shown}}} … -> S.R`")));
                return;
            }
        }
        if let Some(("Try", of)) = self.subject(&r.need.ty).filter(|_| r.native) {
            let sources = self.s.sources(&of);
            let first = sources.first().and_then(|t| self.head(t));
            if sources.iter().any(|t| self.head(t) != first) {
                self.push_once(d.with_help(format!("`{}` takes one kind of value apart: use `case` first to tell them apart", r.what)));
                return;
            }
        }
        let (how, why) = (self.how_to_get(r), self.why_not(r));
        if self.implicits.mixed && why.is_none() && !(r.native && shown.contains('\'')) {
            d = d.with_note("this is a union with cases that can't be told apart when the program runs");
        }
        match (how, why) {
            (Some(help), _) => d = d.with_help(help),
            (None, Some(why)) => d = why(d),
            (None, None) => d = self.or_define_one(d, r, g, &shown),
        }
        self.push_once(d);
    }

    /// Reports a `for` over something that has no `Sequence`.
    pub(super) fn report_not_walked(&mut self, of: &Ty, sources: &[Ty], from: Span) {
        let shown = self.s.display(of, true);
        let d = Diagnostic::error("$typeMismatch", format!("`for` can't loop over `{shown}`"), from).with_label(format!("this is `{shown}`"));
        let walks = "`for` walks a list, a range (`1..=10`), a `String`, or a type with a `Sequence`";
        let own = |t: &Ty| matches!(t.kind, TyKind::Sum(..) | TyKind::Ctor(..) | TyKind::Module(_) | TyKind::Abstract(..));
        self.push_once(match sources {
            _ if sources.iter().any(is_failure) => d.with_help("unwrap it first: `?` passes the failure on, and `?? default` replaces it"),
            [t] if own(t) => {
                // `P 1` is a `P`.
                let sum = if let TyKind::Ctor(c, _) = &t.kind { self.s.sum_of(c).filter(|s| self.s.sums[s].n_params == 0) } else { None };
                let of = sum.map_or_else(|| self.s.display(t, true), |s| s.to_string());
                let of = if of.contains(' ') && !of.starts_with('{') { format!("({of})") } else { of };
                d.with_help(format!("{walks}: `implicit Sequence {of} = {{ … }}`"))
            }
            [_, _, ..] => d.with_help("a loop goes over one kind of sequence: use `case` first to tell them apart"),
            _ => d.with_help(walks),
        });
    }

    /// What to say about a type that can't have a module of the signature, or not a derived one.
    fn why_not(&mut self, r: &Requirement) -> Option<Box<dyn FnOnce(Diagnostic) -> Diagnostic>> {
        let (signature, of) = self.subject(&r.need.ty)?;
        if is_arithmetic(signature) {
            return None;
        }
        let sources = self.s.sources(&of);
        let is = |kind: &dyn Fn(&TyKind) -> bool| sources.iter().any(|t| kind(&t.kind));
        if is(&|k| matches!(k, TyKind::Fn(..) | TyKind::Needs(..))) {
            let verb = if signature == "Showable" { "shown" } else { "compared" };
            return Some(Box::new(move |d| d.with_note(format!("functions can't be {verb}"))));
        }
        if is(&|k| matches!(k, TyKind::Any)) {
            return Some(Box::new(|d| d.with_note("it can be anything, so nothing is known about it").with_help("say what it is first, with a pattern or a type")));
        }
        if signature == "Ord" && !sources.is_empty() && sources.iter().all(|t| matches!(&t.kind, TyKind::Ctor(..)) && self.declaring_name(t).is_none()) {
            return Some(Box::new(|d| d.with_note("nothing says which of the prelude's constructors comes first, so they have no order")));
        }
        if signature == "Ord" && sources.len() > 1 && !is(&|k| matches!(k, TyKind::Skolem(..) | TyKind::Unknown)) {
            return Some(Box::new(|d| d.with_note("only values of one type have an order")));
        }
        if let Some(TyKind::Abstract(..)) = sources.first().map(|t| &t.kind) {
            let name = self.s.display(&sources[0], true);
            let activate = name.rsplit_once('.').map_or_else(String::new, |(module, _)| format!(", and activate it with `use implicit {module}`"));
            return Some(Box::new(move |d| {
                d.with_note("only the module that hides this type knows what it is")
                    .with_help(format!("export one from the module, with an `@implicit` member of the type `{signature} …` in its signature{activate}"))
            }));
        }
        let [t] = &sources[..] else { return None };
        if self.implicits.inexact.is_some() || !DERIVABLE.contains(&signature) || record(t).is_none() {
            return None;
        }
        let shown = self.s.display(t, true);
        Some(Box::new(move |d| match shown.len() < 60 {
            true => d.with_help(format!("add `implicit {signature} {shown} = derive`, or give the type a name with `deriving {signature}`")),
            false => d.with_help(format!("give the type a name, and add `deriving {signature}` to it")),
        }))
    }

    /// What the source calls the type `t`, if it is only a type variable.
    fn written_name(&self, t: &Ty) -> Option<String> {
        let TyKind::Var(v) = t.kind else { return None };
        let name = self.flows_to(v).0.iter().find_map(|w| self.implicits.written_vars.get(w).filter(|n| !n.contains('.')))?;
        (!self.s.has_values(t)).then(|| format!("'{name}"))
    }

    fn or_define_one(&mut self, d: Diagnostic, r: &Requirement, g: &Settling<'_>, shown: &str) -> Diagnostic {
        let module = split_needs(&g.ty).1;
        let function = matches!(module.kind, TyKind::Fn(..)) && g.unmet != Unmet::Root;
        match function {
            _ if effect(&r.need.ty).is_some() => match g.unmet {
                Unmet::Value => d.with_note("a value outside of functions is made once, before `main`, so it can't have effects").with_help(format!("make it a function, or a producer that takes what it needs, as in `f .{{{}: {shown}}} -> …`", r.need.name)),
                _ => {
                    // With the ones that it lists already.
                    let mut listed: Vec<String> = split_needs(&g.ty).0.iter().map(|n| format!("{}: {}", n.name, self.s.display_need(n))).collect();
                    let is_taken = |name: &str| split_needs(&g.ty).0.iter().any(|n| &*n.name == name);
                    let numbered = (2..).map(|i| format!("{}{i}", r.need.name));
                    let name = std::iter::once(r.need.name.to_string()).chain(numbered).find(|n| !is_taken(n)).expect("there are more numbers than parameters");
                    listed.push(format!("{name}: {shown}"));
                    d.with_help(format!("a function with its result type written lists its effects: `{} .{{{}}}`", shown_name(g.name), listed.join("; ")))
                }
            },
            true if r.native && shown.contains('\'') && !self.implicits.written_vars.values().any(|n| shown.contains(&format!("'{n}"))) => d.with_help(format!("write the type of the parameter, or list what it needs: `{} .{{{}: {shown}}}`", shown_name(g.name), r.need.name)),
            true => d.with_help(format!(
                "define one with `@implicit`, or list it as a parameter: `{} .{{{}: {shown}}}`",
                shown_name(g.name),
                r.need.name
            )),
            false if r.native => d.with_help(format!("define one with `implicit {shown} = {{ … }}`")),
            false => d.with_help(format!("define one with `@implicit`, or pass one, as in `{}.{{…}}`", r.what)),
        }
    }

    /// The `derive` whose text has `at`, and the part that it is about.
    fn derived_part(&self, at: Span) -> Option<(Derived, DerivedPart)> {
        let inside = |s: Span| s.file == at.file && s.start <= at.start && at.end <= s.end;
        let d = self.derived.iter().find(|d| inside(d.text))?;
        let part = d.parts.iter().find(|p| inside(p.text))?;
        Some((d.clone(), part.clone()))
    }

    /// Reports a part of a type that has no instance, where the type is derived.
    fn report_underived(&mut self, r: &Requirement, of: &Derived, part: &DerivedPart, shown: &str) {
        let title = format!("`{}` can't be derived for `{}`", of.signature, of.ty);
        let mut d = Diagnostic::error("$cannotDerive", title, of.at);
        d = match &part.what {
            Some(what) => d.with_label(format!("{what} has no `{}`", of.signature)).with_secondary(part.at, format!("nothing gives `{shown}`")),
            None => d.with_label(format!("`{}` has no `Eq`", of.ty)).with_help("equal values must have the same hash, so derive `Eq` too"),
        };
        if part.what.is_some() {
            if let Some(at) = self.implicits.inexact {
                d = d.with_secondary(at, "a derived module is only for a type with exactly these fields");
            }
            d = match self.how_to_get(r) {
                Some(help) => d.with_help(help),
                None => d.with_help(format!("give it one with `implicit {shown} = {{ … }}`")),
            };
        }
        self.push_once(d);
    }

    /// The `deriving` or the `use` that would give what `r` needs.
    fn how_to_get(&mut self, r: &Requirement) -> Option<String> {
        let mut others: Vec<(FileId, Rc<Scope>)> = self.implicits.files.iter().map(|(f, s)| (*f, s.clone())).collect();
        others.sort_by_key(|(f, _)| *f);
        let mut scope = Some(r.scope.clone());
        while let Some(s) = scope {
            others.retain(|(_, o)| !Rc::ptr_eq(o, &s));
            scope = s.outer.clone();
        }
        let signature = r.need.written.as_ref()?.name.clone();
        self.implicits.trials = 0;
        for (_, s) in others {
            for c in s.own.iter().filter(|c| c.scheme.borrow().is_some() && c.key.contains(IMPLICIT)) {
                let mut path = vec![Step { goal: self.s.display_need(&r.need), trying: None }];
                if let Some((_, true)) = self.try_candidate(c, &r.need, r, &mut path) {
                    return Some("another file has one, which `use` activates: `use \"…\"` or `use implicit \"…\"` with its path".into());
                }
            }
        }
        if !DERIVABLE.contains(&&*signature) {
            return None;
        }
        let (_, asked) = self.subject(&r.need.ty)?;
        let names: Vec<String> = self.s.sources(&asked).iter().filter_map(|t| self.declaring_name(t)).collect();
        let first = names.first()?;
        if !names.iter().all(|n| n == first) {
            return None;
        }
        let module = first.rsplit_once('.').map(|(module, _)| module);
        Some(match module.filter(|_| self.derived.iter().any(|d| d.signature == *signature && d.ty == *first)) {
            Some(module) => format!("`{module}` derives one, which `use implicit {module}` activates"),
            None => format!("add `deriving {signature}` to `{first}`"),
        })
    }

    /// The name of the type that the program declares for `t`.
    fn declaring_name(&self, t: &Ty) -> Option<String> {
        let of = match &t.kind {
            TyKind::Sum(n, _) => n.to_string(),
            TyKind::Ctor(n, _) => self.s.sum_of(n).unwrap_or_else(|| n.clone()).to_string(),
            _ => {
                let fields: HashSet<&str> = record(t)?.fields.iter().map(|f| &*f.name).collect();
                let has_them = |te: &TypeExpr| match &te.behind_pure().kind {
                    TypeKind::Sig(ms) => {
                        ms.len() == fields.len() && implicit_params(ms).all(|(n, _)| fields.contains(n.name.as_str()))
                    }
                    _ => false,
                };
                let mut found = self.aliases.iter().filter(|(n, (_, te))| !n.contains('~') && has_them(te)).map(|(n, _)| n);
                return found.next().filter(|_| found.next().is_none()).cloned();
            }
        };
        (!milo_syntax::PRELUDE_TYPES.contains(&of.as_str())).then_some(of)
    }

    /// The signature of the prelude that a module has, and the type that it is for.
    pub(super) fn subject(&self, module: &Ty) -> Option<(&'static str, Ty)> {
        let known = match module.kind {
            TyKind::Var(v) => self.flows_to(v).1.into_iter().find(|t| record(t).is_some())?,
            _ => module.clone(),
        };
        if let Some((signature, mut of)) = self.operands(&known) {
            return Some((signature, of.remove(0)));
        }
        let r = record(&known)?;
        if r.get_type("Item").is_some() {
            if let Some(TyKind::Fn(params, _)) = r.get("uncons").map(|f| &f.ty.kind) {
                return Some(("Sequence", params.first()?.clone()));
            }
        }
        if r.get_type("Value").is_some() && r.get_type("Failure").is_some() {
            if let Some(TyKind::Fn(params, _)) = r.get("split").map(|f| &f.ty.kind) {
                return Some(("Try", params.first()?.clone()));
            }
        }
        let known = [("eq", "Eq"), ("compare", "Ord"), ("hash", "Hash"), ("show", "Showable"), ("error", "Error")];
        let (member, signature) = known.iter().find_map(|(n, signature)| Some((r.get(n)?, *signature)))?;
        if let TyKind::Fn(params, _) = &member.ty.kind { Some((signature, params.first()?.clone())) } else { None }
    }

    /// Whether the modules in two types have the same fields. `of` is what a derived module is
    /// for, and `asked` a type that fits it.
    fn same_fields(&self, of: &Ty, asked: &Ty, depth: usize) -> bool {
        if depth > 12 || !asked.has(Has::VAR) && Rc::ptr_eq(of, asked) {
            return true;
        }
        let deeper = |a: &Ty, b: &Ty| self.same_fields(a, b, depth + 1);
        if let TyKind::Var(_) | TyKind::Union(_) = asked.kind {
            return self.s.sources(asked).iter().all(|t| deeper(of, t));
        }
        let (of, asked) = (self.s.unfold(of).unwrap_or_else(|| of.clone()), self.s.unfold(asked).unwrap_or_else(|| asked.clone()));
        if let (Some(a), Some(b)) = (record(&of), record(&asked)) {
            return a.fields.len() == b.fields.len() && a.fields.iter().all(|f| b.get(&f.name).is_some_and(|g| deeper(&f.ty, &g.ty)));
        }
        match (&of.kind, &asked.kind) {
            (TyKind::Tuple(xs), TyKind::Tuple(ys)) => xs.iter().zip(ys).all(|(x, y)| deeper(x, y)),
            (TyKind::Ctor(n, xs), TyKind::Ctor(m, ys)) | (TyKind::Sum(n, xs), TyKind::Sum(m, ys)) if n == m => {
                xs.iter().zip(ys).all(|(x, y)| deeper(x, y))
            }
            (TyKind::Sum(n, xs), TyKind::Ctor(m, _)) => {
                let mut all = Vec::new();
                if let Some(t) = self.s.expand_sum(n, xs, of.prov) {
                    self.s.alternatives(&t, &mut all);
                }
                all.iter().filter(|t| matches!(&t.kind, TyKind::Ctor(c, _) if c == m)).all(|t| deeper(t, &asked))
            }
            (TyKind::Union(xs), _) => xs.len() < 2 || xs.iter().any(|x| deeper(x, &asked)),
            _ => true,
        }
    }

    /// A candidate around `r` that can't be used because its type isn't known.
    fn unknown_candidates(&self, r: &Requirement) -> Option<String> {
        let mut scope = Some(&r.scope);
        while let Some(s) = scope {
            if let Some(c) = s.own.iter().find(|c| c.scheme.borrow().is_none() && !c.hidden.get() && !c.key.contains(IMPLICIT)) {
                return Some(shown_name(&c.id).to_string());
            }
            scope = s.outer.as_ref();
        }
        None
    }
}

fn candidate(key: String, span: Span, scheme: Option<Scheme>, depth: usize) -> Rc<Candidate> {
    let key: Rc<str> = Rc::from(key);
    Rc::new(Candidate { id: key.clone(), key, span, after: false, depth, scheme: RefCell::new(scheme), hidden: Cell::new(false), derived: false, body: Span::dummy() })
}

/// What to call the thing that takes implicit arguments.
fn what_takes(e: &Expr) -> Rc<str> {
    match &e.kind {
        ExprKind::Paren(e) | ExprKind::ImplicitApp { target: e, .. } | ExprKind::App { callee: e, .. } => what_takes(e),
        ExprKind::Ident(n) => Rc::from(shown_name(n)),
        ExprKind::Field { .. } => Rc::from(expr_path(e).unwrap_or_else(|| "this".into())),
        _ => Rc::from("this"),
    }
}

/// The expression of an argument in `.{…}`.
fn arg_value(a: &ImplicitArg) -> Expr {
    match a {
        ImplicitArg::Positional(e) | ImplicitArg::Named { value: e, .. } => e.clone(),
        ImplicitArg::Pun(path, _) => milo_syntax::pun_expr(path),
    }
}

/// The variables in `t`.
fn vars_in(t: &Ty, out: &mut Vec<VarId>) {
    if !t.has(Has::VAR) {
        return;
    }
    match &t.kind {
        TyKind::Var(v) => {
            if !out.contains(v) {
                out.push(*v);
            }
        }
        _ => parts(t).into_iter().for_each(|(x, _)| vars_in(x, out)),
    }
}

/// The variables that part of a value with the type `t` goes to.
fn outputs_in(t: &Ty, out: &mut Vec<VarId>) {
    match &t.kind {
        TyKind::Var(v) => out.push(*v),
        _ => parts(t).into_iter().filter(|(_, input)| !input).for_each(|(x, _)| outputs_in(x, out)),
    }
}
