//! Types in modules: signatures with type members, paths like `counter.Counter`, sealing, and
//! the scopes of abstract types (slice 4.3; see DESIGN.md, "Abstract types").

use super::*;
use crate::packages::defines;
use crate::PathFact;
use milo_syntax::{path_span, reads_of_types, Reads};

/// The kind of a type member: `Type` takes nothing, and `(Type, Type) -> Type` two types.
fn kind_arity(te: &TypeExpr) -> Option<usize> {
    let is_type = |t: &TypeExpr| matches!(&t.kind, TypeKind::Named { path, args } if path.len() == 1 && path[0].name == "Type" && args.is_empty());
    match &te.kind {
        _ if is_type(te) => Some(0),
        TypeKind::Fn { params, ret, .. } if is_type(ret) && params.iter().all(is_type) => Some(params.len()),
        _ => None,
    }
}

fn suggest_member<'a>(d: Diagnostic, shown: &str, last: &Ident, r: &Record, names: impl Iterator<Item = &'a str>) -> Diagnostic {
    match closest_match(&last.name, names) {
        Some(best) => d.with_suggestion(last.span, best, format!("did you mean `{best}`?")),
        None if r.declared => d.with_note(format!("the signature of `{shown}` decides what can be seen of it")),
        None => d,
    }
}

fn private_member(code: &'static str, shown: &str, last: &Ident, what: &str) -> Diagnostic {
    let name = &last.name;
    Diagnostic::error(code, format!("the {what} `{name}` is private to `{shown}`"), last.span)
        .with_label("only the module itself can name it")
        .with_help(format!("values of it can still be passed around; remove `@private` to name `{shown}.{name}` here"))
}

/// `List` as `List #0`, and the names of the arguments.
pub(super) fn applied(te: &TypeExpr, arity: usize) -> (Vec<String>, TypeExpr) {
    let names: Vec<String> = (0..arity).map(|i| format!("#{i}")).collect();
    let arg = |n: &String| TypeExpr {
        kind: TypeKind::Named { path: vec![Ident { name: n.clone(), span: te.span }], args: Vec::new() },
        span: te.span,
    };
    let TypeKind::Named { path, .. } = &te.kind else { return (names, te.clone()) };
    let kind = TypeKind::Named { path: path.clone(), args: names.iter().map(arg).collect() };
    (names, TypeExpr { kind, span: te.span })
}

/// The body of the `::` type `name`, with its parameters as `TyKind::Param`.
pub(super) fn applied_alias(c: &mut Checker, name: &str, params: &[String], body: &TypeExpr) -> Ty {
    let bound = params.iter().enumerate().map(|(i, p)| (p.clone(), mk(TyKind::Param(i as u32), DUMMY))).collect();
    c.expand_alias(name, body, bound, HashMap::default(), &mut TvCtx::rigid(), DUMMY)
}

/// `geo.inner`, if `e` is written as a path.
pub(super) fn expr_path(e: &Expr) -> Option<String> {
    match &e.kind {
        ExprKind::Ident(n) => Some(n.clone()),
        ExprKind::Field { target, field } => Some(format!("{}.{}", expr_path(target)?, field.name)),
        _ => None,
    }
}

/// A path as it was written.
pub(super) fn shown_path(path: &[Ident]) -> String {
    path.iter().map(|id| id.name.as_str()).collect::<Vec<_>>().join(".")
}

/// What the types of a file depend on, through each other.
#[derive(Default)]
pub(super) struct TypeReads {
    by_name: HashMap<String, Reads>,
}

impl TypeReads {
    pub(super) fn new(items: &[Item]) -> Self {
        let mut by_name: HashMap<String, Reads> = HashMap::default();
        for item in items {
            let (names, types): (Vec<&Ident>, Vec<&TypeExpr>) = match &item.kind {
                ItemKind::TypeDef { name, body, .. } => (vec![name], vec![body]),
                ItemKind::QuickEnum { name, variants, .. } => {
                    ([name].into_iter().chain(variants.iter().map(|v| &v.name)).collect(), variants.iter().flat_map(payload_types).collect())
                }
                ItemKind::CtorHead(decl) => (vec![&decl.name], payload_types(decl)),
                _ => continue,
            };
            for name in names {
                by_name.insert(name.name.clone(), reads_of_types(types.iter().copied()));
            }
        }
        Self { by_name }
    }

    /// The values that something needs, with the ones that its types need.
    pub(super) fn values(&self, reads: Reads) -> Vec<String> {
        let mut values: Vec<String> = reads.values.into_iter().map(|(n, _)| n).collect();
        let mut seen: HashSet<&str> = HashSet::default();
        let mut work: Vec<&str> = reads.types.iter().map(String::as_str).collect();
        while let Some(name) = work.pop() {
            let Some((name, inner)) = self.by_name.get_key_value(name) else { continue };
            if seen.insert(name) {
                values.extend(inner.values.iter().map(|(n, _)| n.clone()));
                work.extend(inner.types.iter().map(String::as_str));
            }
        }
        values
    }

    /// The values that the type `name` depends on.
    pub(super) fn values_of(&self, name: &str) -> Vec<String> {
        self.values(Reads { types: vec![name.to_string()], ..Reads::default() })
    }
}

fn payload_types(decl: &CtorDecl) -> Vec<&TypeExpr> {
    let of = |p: &'_ CtorParam| matches!(p, CtorParam::Type(_) | CtorParam::Named { .. });
    decl.params
        .iter()
        .filter(|p| of(p))
        .map(|p| match p {
            CtorParam::Type(t) | CtorParam::Named { ty: t, .. } => t,
            CtorParam::Untyped(_) => unreachable!("filtered out"),
        })
        .collect()
}

/// A type in a declaration that is read from a value (`Msg ::= Count counter.Counter`). It gets
/// its meaning when the value has a type.
pub(super) struct Pending {
    name: Rc<str>,
    path: Vec<Ident>,
    args: usize,
}

/// A type member that says which type it is: its name, parameters and right side.
type Manifest<'a> = (&'a Ident, &'a [TypeParam], &'a TypeExpr);

/// The abstract types that were opened belong to this body.
pub(super) struct Body {
    outer: u32,
}

impl Checker {
    // ---- Signatures ----------------------------------------------------------------------

    pub(super) fn sig_type(&mut self, members: &[SigMember], cx: &mut TvCtx, sp: Span) -> Ty {
        let saved = cx.members.clone();
        let mut first: HashMap<&str, Span> = HashMap::default();
        let mut hidden: Vec<u32> = Vec::new();
        let mut types: Vec<TypeMember> = Vec::new();
        let mut manifest: Vec<Manifest> = Vec::new();
        for m in members {
            let (name, abstract_kind) = match &m.kind {
                SigMemberKind::Value { name, optional, ty } if is_type_name(&name.name) => (name, Some((*optional, ty))),
                SigMemberKind::TypeMember { name, .. } => (name, None),
                SigMemberKind::Value { .. } => continue,
            };
            if let Some(before) = first.insert(&name.name, name.span) {
                self.duplicate_member("type", name, before);
                continue;
            }
            match (abstract_kind, &m.kind) {
                (Some((optional, te)), _) => {
                    let member = self.abstract_member(name, optional, te);
                    if let Some(id) = defines(&member) {
                        hidden.push(id);
                    }
                    cx.members.insert(name.name.clone(), member.clone());
                    types.push(member);
                }
                (None, SigMemberKind::TypeMember { params, ty, .. }) => manifest.push((name, params, ty)),
                _ => {}
            }
        }
        self.read_manifest(&manifest, cx, &mut types);
        // In the order they were written.
        types.sort_by_key(|m| first.get(&*m.name).map(|s| s.start));

        let mut fields: Vec<Field> = Vec::new();
        for m in members {
            let SigMemberKind::Value { name, optional, ty } = &m.kind else { continue };
            if is_type_name(&name.name) {
                continue;
            }
            let ty = self.member_type(ty, cx);
            if let Some(before) = first.insert(&name.name, name.span) {
                self.duplicate_member("field", name, before);
                continue;
            }
            fields.push(Field { name: Rc::from(name.name.as_str()), optional: *optional, ty });
        }
        cx.members = saved;
        let module = mk(TyKind::Module(Record { fields, types, exact: false, declared: true }), sp);
        self.hide(hidden, module)
    }

    fn hide(&mut self, hidden: Vec<u32>, module: Ty) -> Ty {
        if hidden.is_empty() {
            return module;
        }
        let prov = module.prov;
        mk(TyKind::Exists(hidden.into(), module), prov)
    }

    /// `State: Type`. The error for anything else after the `:` leaves it unknown.
    fn abstract_member(&mut self, name: &Ident, optional: bool, te: &TypeExpr) -> TypeMember {
        let shown: Rc<str> = Rc::from(name.name.as_str());
        let arity = kind_arity(te);
        if arity.is_none() {
            let d = Diagnostic::error("$notAKind", format!("`{}` is a type, so a kind goes after the `:`", name.name), te.span)
                .with_label("this is a type, not a kind")
                .with_help(format!(
                    "write `{0}: Type` for a type that each module chooses, or `{0} :: …` to say which type it is",
                    name.name
                ))
                .with_note("a signature lists types and values; constructors stay inside the module, or are declared outside both");
            self.push_once(d);
            return TypeMember { name: shown, params: Rc::default(), ty: unknown(), prov: name.span };
        }
        if optional {
            let d = Diagnostic::error("$optionalType", format!("the type `{}` can't be optional", name.name), name.span)
                .with_label("a type can't be tested for at run time")
                .with_suggestion(Span { start: name.span.end, end: te.span.start, ..te.span }, ": ", "require it");
            self.push_once(d);
        }
        let params: Vec<u32> = (0..arity.unwrap_or(0)).map(|_| self.fresh_id(name.span)).collect();
        self.s.fresh_abstract(&shown, &params, name.span).1
    }

    fn fresh_id(&mut self, prov: Span) -> u32 {
        let TyKind::Skolem(_, id) = self.s.skolem("^P", prov).kind else { unreachable!() };
        id
    }

    /// The types that a signature gives (`R :: Int`), each after the ones it mentions.
    fn read_manifest(&mut self, manifest: &[Manifest], cx: &mut TvCtx, types: &mut Vec<TypeMember>) {
        let deps: Vec<Vec<usize>> = manifest
            .iter()
            .map(|(_, params, te)| {
                let reads = reads_of_types([*te]).types;
                let others = reads.iter().filter(|n| !params.iter().any(|p| p.name.name == **n));
                others.filter_map(|n| manifest.iter().position(|(id, ..)| id.name == *n)).collect()
            })
            .collect();
        for group in strongly_connected(&deps) {
            let cyclic = group.len() > 1 || deps[group[0]].contains(&group[0]);
            for i in group {
                let (name, params, te) = manifest[i];
                if !params.is_empty() && !cyclic {
                    let member = self.with_params(name, params, te, cx);
                    cx.members.insert(name.name.clone(), member.clone());
                    types.push(member);
                    continue;
                }
                let arity = if cyclic { None } else { self.constructor_arity(te, cx).filter(|n| *n > 0) };
                if let Some(arity) = arity {
                    // `Queue :: List`
                    let member = self.constructor(te, name, arity, cx);
                    cx.members.insert(name.name.clone(), member.clone());
                    types.push(member);
                    continue;
                }
                let ty = if cyclic {
                    let d = Diagnostic::error("$cyclicType", format!("the type `{}` is defined as itself", name.name), name.span)
                        .with_label("needs itself")
                        .with_help("declare a type that contains itself outside the signature, and mention it here");
                    self.push_once(d);
                    unknown()
                } else {
                    self.ty_of(te, cx)
                };
                let member = TypeMember { ty, ..self.unknown_constructor(name, params.len()) };
                cx.members.insert(name.name.clone(), member.clone());
                types.push(member);
            }
        }
    }

    /// `Queue T :: List T`
    fn with_params(&mut self, name: &Ident, params: &[TypeParam], te: &TypeExpr, cx: &mut TvCtx) -> TypeMember {
        self.reject_repeated(params);
        let (bound, members) = (cx.bound.clone(), cx.members.clone());
        let mut ids = Vec::new();
        for p in params {
            let own = &p.name.name;
            let t = self.s.skolem(&format!("^{own}"), p.span);
            if let TyKind::Skolem(_, id) = t.kind {
                ids.push(id);
            }
            // The parameters hide the signature's own types.
            cx.members.remove(own);
            cx.bound.insert(own.clone(), t);
            let arity = self.param_arity(p);
            if arity > 0 {
                let d = Diagnostic::error("$unsupportedKind", "a type in a signature can't have a parameter that takes types yet", p.span)
                    .with_label("this takes types")
                    .with_help(format!("take the whole type instead: `{own}` for `{own} Int`"));
                self.push_once(d);
                cx.members.insert(own.clone(), self.unknown_constructor(&p.name, arity));
            }
        }
        let ty = self.ty_of(te, cx);
        (cx.bound, cx.members) = (bound, members);
        TypeMember { name: Rc::from(name.name.as_str()), params: ids.into(), ty, prov: name.span }
    }

    /// Reports `Pair A A`.
    pub(super) fn reject_repeated(&mut self, params: &[TypeParam]) {
        for (i, p) in params.iter().enumerate() {
            let Some(before) = params[..i].iter().find(|q| q.name.name == p.name.name) else { continue };
            let d = Diagnostic::error("$duplicateDefinition", format!("the parameter `{}` is declared twice", p.name.name), p.name.span)
                .with_label("declared again here")
                .with_secondary(before.name.span, "first declared here");
            self.push_once(d);
        }
    }

    /// An alias is read once for each use, so its problems are found many times.
    pub(super) fn push_once(&mut self, d: Diagnostic) {
        if !self.diags.iter().any(|e| e.span == d.span && e.code == d.code) {
            self.diags.push(d);
        }
    }

    fn duplicate_member(&mut self, what: &str, name: &Ident, before: Span) {
        let d = Diagnostic::error("$duplicateDefinition", format!("the {what} `{}` is declared twice", name.name), name.span)
            .with_label("declared again here")
            .with_secondary(before, "first declared here");
        self.push_once(d);
    }

    // ---- Types that take types --------------------------------------------------------------

    /// How many types the parameter `(F: Type -> Type)` takes. A plain one takes none.
    pub(super) fn param_arity(&mut self, p: &TypeParam) -> usize {
        let Some(kind) = &p.kind else { return 0 };
        kind_arity(kind).unwrap_or_else(|| {
            let name = &p.name.name;
            let d = Diagnostic::error("$notAKind", format!("the parameter `{name}` is a type, so a kind goes after the `:`"), kind.span)
                .with_label("this is a type, not a kind")
                .with_help(format!("write `{name}` for any type, or `({name}: Type -> Type)` for one that takes a type, such as `List`"));
            self.push_once(d);
            0
        })
    }

    pub(super) fn unknown_constructor(&mut self, name: &Ident, arity: usize) -> TypeMember {
        let params: Vec<u32> = (0..arity).map(|_| self.fresh_id(name.span)).collect();
        TypeMember { name: Rc::from(name.name.as_str()), params: params.into(), ty: unknown(), prov: name.span }
    }

    pub(super) fn not_a_constructor(&mut self, name: &str, found: usize, sp: Span) -> Ty {
        let kind = milo_syntax::ast::kind_of(found);
        let d = Diagnostic::error("$arityMismatch", format!("the parameter `{name}` takes no arguments, found {found}"), sp)
            .with_label("used as a type that takes types")
            .with_help(format!("say so where it is declared: `({name}: {kind})`"));
        self.push_once(d);
        unknown()
    }

    /// How many types `te` takes, if it is a bare name like `List` or `queue.Queue`.
    pub(super) fn constructor_arity(&mut self, te: &TypeExpr, cx: &TvCtx) -> Option<usize> {
        let TypeKind::Named { path, args } = &te.kind else { return None };
        if !args.is_empty() {
            return None;
        }
        let [id] = &path[..] else {
            // `S.Item`, for an implicit parameter `S`, is a plain type.
            if self.declaring || needed_type(path, args, cx).is_some() {
                return None;
            }
            return self.type_member(path, false).map(|m| m.params.len());
        };
        let name = id.name.as_str();
        if let Some(m) = cx.members.get(name) {
            return Some(m.params.len());
        }
        if cx.bound.contains_key(name) || cx.params.iter().any(|p| p == name) {
            return None;
        }
        if let Some(s) = self.s.sums.get(name) {
            return Some(s.n_params as usize);
        }
        if let Some(c) = self.s.ctors.get(name) {
            return Some(c.payload.len());
        }
        if let Some((params, body)) = self.aliases.get(name).cloned() {
            if params.is_empty() && !self.rereading.iter().any(|n| n == name) {
                self.rereading.push(name.to_string());
                let n = self.constructor_arity(&body, &TvCtx::rigid());
                self.rereading.pop();
                return Some(n.unwrap_or(0));
            }
            return Some(params.len());
        }
        BUILTIN_TYPES.iter().find(|(n, _)| *n == name).map(|(_, n)| *n)
    }

    /// The type that `te` names, as a function of its arguments.
    pub(super) fn constructor(&mut self, te: &TypeExpr, label: &Ident, arity: usize, cx: &TvCtx) -> TypeMember {
        let (names, body) = applied(te, arity);
        let mut inner = TvCtx { bound: cx.bound.clone(), members: cx.members.clone(), ..TvCtx::rigid() };
        let mut ids = Vec::new();
        for (i, n) in names.into_iter().enumerate() {
            let t = self.s.skolem(&format!("^{}", param_letter(i)), label.span);
            if let TyKind::Skolem(_, id) = t.kind {
                ids.push(id);
            }
            inner.bound.insert(n, t);
        }
        let ty = self.ty_of(&body, &mut inner);
        TypeMember { name: Rc::from(label.name.as_str()), params: ids.into(), ty, prov: label.span }
    }

    /// The type variable `family` as a function of its arguments.
    fn constructor_of(&mut self, family: &Ty, label: &Ident, arity: usize) -> TypeMember {
        if matches!(family.kind, TyKind::Unknown) {
            return self.unknown_constructor(label, arity);
        }
        let params: Vec<Ty> = (0..arity).map(|i| self.s.skolem(&format!("^{}", param_letter(i)), label.span)).collect();
        let ids: Vec<u32> = params.iter().filter_map(|t| if let TyKind::Skolem(_, id) = t.kind { Some(id) } else { None }).collect();
        let ty = mk(TyKind::Applied(family.clone(), params), label.span);
        TypeMember { name: Rc::from(label.name.as_str()), params: ids.into(), ty, prov: label.span }
    }

    /// Says why nothing like `'F 'A` can be the type of what was found, and notes that it is
    /// reported.
    pub(super) fn nameless_note(&mut self, m: &Mismatch) -> Option<String> {
        let TyKind::Applied(h, args) = &m.expected.kind else { return None };
        let TyKind::Var(v) = h.kind else { return None };
        if self.s.known_family(h).is_some() {
            return None;
        }
        if let TyKind::Applied(..) = m.found.kind {
            let family = self.s.display(&mk(TyKind::Applied(h.clone(), Vec::new()), m.expected.prov), false);
            return Some(format!("nothing says what `{family}` does with what it is given, so that has to be the same type"));
        }
        self.nameless.extend(self.s.same_family(v));
        let (found, wanted) = (self.s.display(&m.found, true), self.s.display(&m.expected, false));
        let mut all = Vec::new();
        super::coverage::flatten_union(std::slice::from_ref(&m.found), &mut all);
        Some(match all.len() {
            1 => format!("`{wanted}` stands for a type that is given {}, such as `Option Int`", if args.len() == 1 { "another" } else { "others" }),
            _ => format!("`{wanted}` stands for a type by its name, such as `Option Int`, and `{found}` is a union without one"),
        })
    }

    /// What `te` is, where a type that takes types goes: `'F` or `List`. It is only for messages.
    pub(super) fn family(&mut self, te: &TypeExpr, arity: usize, cx: &mut TvCtx) -> Ty {
        if let (TypeKind::Var { name, .. }, _) = (&te.kind, arity) {
            let family = self.written_family(name, arity, cx, te.span);
            return mk(TyKind::Applied(family, Vec::new()), te.span);
        }
        let label = Ident { name: "F".into(), span: te.span };
        let of = match self.constructor_arity(te, cx) {
            Some(n) if n == arity => self.constructor(te, &label, arity, cx).ty,
            _ => return unknown(),
        };
        match &of.kind {
            TyKind::Applied(h, _) => mk(TyKind::Applied(h.clone(), Vec::new()), te.span),
            TyKind::Sum(n, _) | TyKind::Ctor(n, _) => mk(TyKind::Family(n.clone(), None), te.span),
            TyKind::Abstract(n, id, _) => mk(TyKind::Family(n.clone(), Some(*id)), te.span),
            _ => match &te.kind {
                TypeKind::Named { path, .. } => {
                    let name: Vec<&str> = path.iter().map(|id| id.name.as_str()).collect();
                    mk(TyKind::Family(Rc::from(name.join(".")), None), te.span)
                }
                _ => unknown(),
            },
        }
    }

    /// `Functor List`: a type with a parameter that takes types.
    pub(super) fn with_constructors(&mut self, name: &str, args: &[TypeExpr], cx: &mut TvCtx, sp: Span) -> Ty {
        let (params, body) = self.aliases[name].clone();
        let kinds = self.alias_kinds[name].clone();
        if params.len() != args.len() {
            return self.wrong_type_args(name, params.len(), args.len(), sp);
        }
        let (mut bound, mut constructors) = (HashMap::default(), HashMap::default());
        for ((p, arity), a) in params.into_iter().zip(kinds).zip(args) {
            if arity == 0 {
                let t = self.ty_of(a, cx);
                bound.insert(p, t);
                continue;
            }
            let label = Ident { name: p.clone(), span: a.span };
            // `Functor 'F`
            let given = if let TypeKind::Var { name: var, args } = &a.kind {
                if args.is_empty() {
                    let family = self.written_family(var, arity, cx, a.span);
                    constructors.insert(p, self.constructor_of(&family, &label, arity));
                    continue;
                }
                None
            } else {
                Some(self.constructor_arity(a, cx))
            };
            let c = match given {
                Some(Some(n)) if n == arity => self.constructor(a, &label, arity, cx),
                Some(n) => {
                    let known = n.is_some() || !matches!(&a.kind, TypeKind::Named { args, .. } if args.is_empty());
                    if known {
                        self.wrong_kind(name, &p, arity, n.unwrap_or(0), a.span);
                    } else {
                        self.ty_of(a, cx);
                    }
                    self.unknown_constructor(&label, arity)
                }
                None => self.unknown_constructor(&label, arity),
            };
            constructors.insert(p, c);
        }
        self.expand_alias(name, &body, bound, constructors, cx, sp)
    }

    fn wrong_kind(&mut self, name: &str, param: &str, takes: usize, found: usize, span: Span) {
        let what = |n: usize| match n {
            0 => "no types".to_string(),
            1 => "1 type".to_string(),
            n => format!("{n} types"),
        };
        let mut d = Diagnostic::error("$arityMismatch", format!("`{name}` needs a type that takes {}, and this one takes {}", what(takes), what(found)), span)
            .with_label(format!("takes {}", what(found)));
        if takes == 1 && found == 0 {
            d = d.with_help(format!("`{param}` is given its argument inside `{name}`: write `List`, not `List Int`"));
        }
        self.push_once(d);
    }

    /// `A & B` for signatures with types. A type that one side says is that in the other too.
    pub(super) fn intersect_types(&mut self, a: &Ty, b: &Ty, sp: Span) -> Option<Ty> {
        let (p, q) = (record(a)?.clone(), record(b)?.clone());
        let mut hidden: Vec<u32> = Vec::new();
        for t in [a, b] {
            if let TyKind::Exists(ids, _) = &t.kind {
                hidden.extend(ids.iter());
            }
        }
        let mut known: Vec<(u32, TypeMember)> = Vec::new();
        for m in &p.types {
            let Some(n) = q.get_type(&m.name) else { continue };
            let arity = m.params.len() == n.params.len();
            let hides = |t: &TypeMember| defines(t).filter(|id| arity && hidden.contains(id));
            match (hides(m), hides(n)) {
                (_, Some(id)) => known.push((id, m.clone())),
                (Some(id), None) => known.push((id, n.clone())),
                (None, None) => {
                    if self.s.constrain_equal(m, n).is_err() {
                        let (x, y) = (self.s.display(&m.ty, true), self.s.display(&n.ty, true));
                        let d = Diagnostic::error("$emptyIntersection", format!("the type `{}` can't be both `{x}` and `{y}`", m.name), sp)
                            .with_label("no module has both types")
                            .with_secondary(m.prov, format!("`{}` is `{x}` here", m.name))
                            .with_secondary(n.prov, format!("and `{y}` here"));
                        self.push_once(d);
                        return Some(unknown());
                    }
                }
            }
        }
        hidden.retain(|id| known.iter().all(|(k, _)| k != id));
        let fill = |c: &Self, r: &Record| {
            let t = c.s.fill(&mk(TyKind::Module(r.clone()), sp), &known);
            let mut filled = record(&t).expect("still a module").clone();
            for (new, old) in filled.types.iter_mut().zip(&r.types) {
                if let Some((_, m)) = defines(old).and_then(|id| known.iter().find(|(k, _)| *k == id)) {
                    new.prov = m.prov;
                }
            }
            filled
        };
        let merged = {
            let (p, q) = (fill(self, &p), fill(self, &q));
            self.intersect_records(&p, &q)
        };
        Some(self.hide(hidden, mk(TyKind::Module(merged), sp)))
    }

    // ---- Types of a module literal ---------------------------------------------------------

    /// The type that a literal declares under `name`; the declaration itself was moved to the
    /// top of the file (`milo-syntax`, `lift.rs`).
    pub(super) fn declared_type(&mut self, name: &Ident, global: &str) -> TypeMember {
        let id = |n: String| Ident { name: n, span: name.span };
        let named = |path: Ident, args: Vec<TypeExpr>| TypeExpr { kind: TypeKind::Named { path: vec![path], args }, span: name.span };
        let params: Vec<String> = match (self.aliases.get(global), self.s.sums.get(global), self.s.ctors.get(global)) {
            // `Queue :: List`
            (Some((params, body)), ..) if params.is_empty() => {
                let body = body.clone();
                let arity = self.constructor_arity(&body, &TvCtx::rigid()).unwrap_or(0);
                (0..arity).map(param_letter).collect()
            }
            (Some((params, _)), ..) => params.clone(),
            (None, Some(sum), _) => (0..sum.n_params as usize).map(param_letter).collect(),
            (None, None, Some(c)) => (0..c.payload.len()).map(param_letter).collect(),
            _ => Vec::new(),
        };
        let mut cx = TvCtx::rigid();
        let mut ids = Vec::new();
        for (i, p) in params.iter().enumerate() {
            let t = self.s.skolem(&format!("^{p}"), name.span);
            if let TyKind::Skolem(_, id) = t.kind {
                ids.push(id);
            }
            cx.bound.insert(format!("#{i}"), t);
        }
        let args = (0..params.len()).map(|i| named(id(format!("#{i}")), Vec::new())).collect();
        let ty = self.ty_of(&named(id(global.to_string()), args), &mut cx);
        TypeMember { name: Rc::from(name.name.as_str()), params: ids.into(), ty, prov: name.span }
    }

    // ---- Paths ---------------------------------------------------------------------------

    /// The module that every value of type `t` is, if that is known.
    pub(super) fn module_of(&self, t: &Ty) -> Option<Record> {
        let mut found: Option<Ty> = None;
        for s in self.s.sources(t) {
            let s = self.s.unfold(&s).unwrap_or(s);
            record(&s)?;
            match &found {
                Some(f) if self.s.is_sub(f, &s) && self.s.is_sub(&s, f) => {}
                Some(_) => return None,
                None => found = Some(s),
            }
        }
        found.as_ref().and_then(record).cloned()
    }

    /// What `counter.Counter` names. `ctor`: a constructor would do too.
    pub(super) fn type_member(&mut self, path: &[Ident], ctor: bool) -> Option<TypeMember> {
        // A type is read more than once, and its names may be out of scope later.
        if self.unknown_paths.contains(&path_span(path)) {
            return None;
        }
        let found = self.find_member(path, ctor);
        if found.is_none() {
            self.unknown_paths.insert(path_span(path));
        }
        found
    }

    fn find_member(&mut self, path: &[Ident], ctor: bool) -> Option<TypeMember> {
        let span = path_span(path);
        let [root, inner @ .., last] = path else { return None };
        // One at the top of a file is meant wherever this is read again, whatever hides it there.
        let (name, global) = root.name.strip_prefix(TOP).map_or((root.name.as_str(), false), |top| (top, true));
        let scoped = self.scopes.iter().rev().find_map(|s| s.get(name)).filter(|_| !global);
        // A pattern is looked at again when its names are out of scope.
        if let (None, false, Some(m)) = (scoped, global, self.paths.get(&span)) {
            return Some(m.clone());
        }
        if scoped.is_none() && !self.globals.contains_key(name) {
            self.unbound_root(root);
            return None;
        }
        let mut t = if global {
            let scopes = std::mem::take(&mut self.scopes);
            let t = self.lookup(name, root.span);
            self.scopes = scopes;
            t
        } else {
            self.lookup(name, root.span)
        };
        let mut at: Vec<Ident> = vec![root.clone()];
        for id in inner {
            let r = self.module_at(&t, &at, ctor)?;
            let Some(f) = r.get(&id.name).filter(|f| !f.optional) else {
                let wanted = Field { name: Rc::from(id.name.as_str()), optional: false, ty: unknown() };
                let wanted = mk(TyKind::Module(Record { fields: vec![wanted], ..Record::default() }), id.span);
                let whole = mk(TyKind::Module(r.clone()), t.prov);
                if let Some(kind) = Solver::field_problem(&r, record(&wanted).expect("just made")) {
                    let d = self.field_problem(&whole, &Solver::failed(&whole, &wanted, kind), id.span);
                    self.push_once(d);
                }
                return None;
            };
            t = self.s.open(&f.ty);
            at.push(id.clone());
        }
        let r = self.module_at(&t, &at, ctor)?;
        let Some(m) = r.get_type(&last.name).cloned() else {
            self.no_such_type(&at, last, &r, ctor);
            return None;
        };
        self.paths.insert(span, m.clone());
        let fact = match &m.ty.kind {
            TyKind::Ctor(c, _) if ctor => PathFact::Ctor(c.to_string()),
            _ => {
                let params: Vec<String> = (0..m.params.len()).map(|i| format!("#{i}")).collect();
                PathFact::Type { params, body: self.test_expr(&m.ty, &m.params, span) }
            }
        };
        self.facts.paths.insert(span, fact);
        Some(m)
    }

    fn module_at(&mut self, t: &Ty, at: &[Ident], ctor: bool) -> Option<Record> {
        if let Some(r) = self.module_of(t) {
            return Some(r);
        }
        let span = path_span(at);
        let shown = shown_path(at);
        let sources = self.s.sources(t);
        let what = if ctor { "constructors" } else { "types" };
        let d = if sources.iter().any(|s| matches!(s.kind, TyKind::Unknown)) {
            // Something that isn't covered yet, as opposed to something that nothing is known about.
            if self.s.has_values(t) || matches!(t.kind, TyKind::Unknown) {
                return None;
            }
            Diagnostic::error("$unknownType", format!("nothing says which {what} `{shown}` has"), span)
                .with_label("its type isn't known here")
                .with_help("annotate it with a signature, or define it before this")
        } else if sources.iter().all(|s| self.s.is_module(s)) {
            Diagnostic::error("$unknownType", format!("`{shown}` can be one of several modules"), span)
                .with_label("each has types of its own")
        } else {
            let whole = self.s.display(t, true);
            let mut d = Diagnostic::error("$notAModule", format!("`{shown}` has no {what}"), span).with_label(format!("this is `{whole}`"));
            if let Some(note) = sources.iter().find_map(|s| self.abstract_note(s)) {
                d = d.with_note(note);
            }
            d
        };
        self.push_once(d);
        None
    }

    fn unbound_root(&mut self, root: &Ident) {
        let names = self.scopes.iter().flat_map(|s| s.keys()).chain(self.globals.keys()).map(String::as_str);
        let mut d = Diagnostic::error("$unboundName", format!("unbound name `{}`", root.name), root.span).with_label("not found in this scope");
        if let Some(best) = self.names.suggest(&root.name, root.span, names).map(str::to_string) {
            d = d.with_suggestion(root.span, best.clone(), format!("did you mean `{best}`?"));
        }
        self.push_once(d);
    }

    fn no_such_type(&mut self, at: &[Ident], last: &Ident, r: &Record, ctor: bool) {
        let shown = shown_path(at);
        let d = if ctor {
            self.no_such_ctor(&shown, last, r)
        } else if self.is_private_at(&shown, last) {
            private_member("$unknownType", &shown, last, "type")
        } else {
            let d = Diagnostic::error("$unknownType", format!("`{shown}` has no type `{}`", last.name), last.span)
                .with_label("not one of its types");
            suggest_member(d, &shown, last, r, r.types.iter().map(|m| &*m.name))
        };
        self.push_once(d);
    }

    /// Whether the module at `shown` has a `@private` type or constructor with this name.
    fn is_private_at(&self, shown: &str, last: &Ident) -> bool {
        let name = format!("{}.{}~private", shown.trim_start_matches(TOP), last.name);
        self.aliases.contains_key(&name) || self.s.sums.contains_key(name.as_str()) || self.s.ctors.contains_key(name.as_str())
    }

    pub(super) fn no_such_ctor(&self, shown: &str, last: &Ident, r: &Record) -> Diagnostic {
        if self.is_private_at(shown, last) {
            return private_member("$unboundConstructor", shown, last, "constructor");
        }
        let is_type = r.get_type(&last.name).is_some();
        let d = Diagnostic::error("$unboundConstructor", format!("`{shown}` has no constructor `{}`", last.name), last.span)
            .with_label(if is_type { "this is a type, not a constructor" } else { "not one of its constructors" });
        if is_type && !r.declared {
            return d;
        }
        let ctors = r.types.iter().filter(|m| matches!(m.ty.kind, TyKind::Ctor(..)));
        suggest_member(d, shown, last, r, ctors.map(|m| &*m.name))
    }

    /// The constructor that a pattern names, by itself or in a module.
    pub(super) fn pattern_ctor(&self, path: &[Ident]) -> Option<Rc<str>> {
        match path {
            [id] => self.s.ctors.get(id.name.as_str()).map(|c| c.name.clone()),
            _ => match &self.paths.get(&path_span(path))?.ty.kind {
                TyKind::Ctor(c, _) => Some(c.clone()),
                _ => None,
            },
        }
    }

    /// The type of a constructor pattern that goes through a module: `shapes.Circle r`.
    pub(super) fn check_path_pattern(&mut self, path: &[Ident], args: usize, span: Span) {
        if path.len() < 2 {
            return;
        }
        let Some(m) = self.type_member(path, true) else { return };
        let TyKind::Ctor(c, payload) = &m.ty.kind else { return };
        if payload.len() != args {
            let takes = payload.len();
            let mut d = Diagnostic::error("$arityMismatch", format!("constructor `{c}` expects {takes} argument(s), got {args}"), span)
                .with_label(format!("expected {takes} argument(s), found {args}"));
            if args == 0 {
                let holes = vec!["_"; takes].join(" ");
                d = d.with_suggestion(span, format!("{} {holes}", shown_path(path)), format!("to match any `{c}`, use `_` for its payload"));
            }
            self.push_once(d);
        }
    }

    /// A type as `milo-hir` needs it for a run-time test, in names that mean the same
    /// everywhere. What can't be tested is an `Any`.
    pub(super) fn test_expr(&self, t: &Ty, params: &[u32], span: Span) -> TypeExpr {
        let go = |x: &Ty| self.test_expr(x, params, span);
        let all = |xs: &[Ty]| xs.iter().map(go).collect::<Vec<_>>();
        let named = |n: &str, args: Vec<TypeExpr>| TypeKind::Named { path: vec![Ident { name: n.to_string(), span }], args };
        let kind = match &t.kind {
            TyKind::Prim(Prim::Unit) => TypeKind::Unit,
            TyKind::Prim(p) => named(p.name(), Vec::new()),
            TyKind::AtomLit(a) => TypeKind::Atom(a.to_string()),
            TyKind::Lit(Lit::Ints(a, b)) if a == b => TypeKind::IntLit(*a),
            TyKind::Lit(Lit::Float(x)) => TypeKind::FloatLit(f64::from_bits(*x)),
            TyKind::Lit(Lit::Str(s)) => TypeKind::StringLit(s.to_string()),
            TyKind::Filter(b, ops) => {
                return ops.iter().fold(go(b), |t, op| {
                    let q = go(&self.s.pat_type(op.pat));
                    let kind = if op.keep { TypeKind::Inter(vec![t, q]) } else { TypeKind::Diff(Box::new(t), Box::new(q)) };
                    TypeExpr { kind, span }
                });
            }
            TyKind::Ctor(n, xs) | TyKind::Sum(n, xs) => named(n, all(xs)),
            TyKind::Tuple(xs) => TypeKind::Tuple(all(xs)),
            TyKind::Union(xs) => TypeKind::Union(all(xs)),
            TyKind::Inter(xs) => TypeKind::Inter(all(xs)),
            TyKind::Fn(ps, r) => TypeKind::Fn { implicits: Vec::new(), params: all(ps), ret: Box::new(go(r)) },
            TyKind::Needs(_, r) => return go(r),
            TyKind::Skolem(_, id) => match params.iter().position(|p| p == id) {
                Some(i) => named(&format!("#{i}"), Vec::new()),
                None => named("Any", Vec::new()),
            },
            TyKind::Module(_) | TyKind::Exists(..) => {
                let r = record(t).expect("a module");
                let member = |f: &Field| SigMember {
                    attrs: Vec::new(),
                    kind: SigMemberKind::Value { name: Ident { name: f.name.to_string(), span }, optional: f.optional, ty: go(&f.ty) },
                    span,
                };
                TypeKind::Sig(r.fields.iter().map(member).collect())
            }
            _ => named("Any", Vec::new()),
        };
        TypeExpr { kind, span }
    }

    /// Whether a type has types of its own, or is given types that take types: `milo-hir`
    /// doesn't follow those.
    pub(super) fn has_own_types(&self, te: &TypeExpr, seen: &mut Vec<String>) -> bool {
        match &te.kind {
            TypeKind::Sig(members) if members.iter().any(|m| matches!(m.kind, SigMemberKind::TypeMember { .. })) => return true,
            TypeKind::Named { path, args } if path.len() == 1 => {
                let name = &path[0].name;
                if self.alias_kinds.contains_key(name) {
                    return true;
                }
                if let Some((params, body)) = self.aliases.get(name).filter(|_| !seen.contains(name)) {
                    if params.len() != args.len() {
                        return true;
                    }
                    seen.push(name.clone());
                    if self.has_own_types(body, seen) {
                        return true;
                    }
                }
            }
            _ => {}
        }
        recursive::type_parts(te).into_iter().any(|x| self.has_own_types(x, seen))
    }

    // ---- Paths in declarations -------------------------------------------------------------

    /// A type that is read before its module has a type.
    pub(super) fn pending_type(&mut self, path: &[Ident], args: Vec<Ty>, sp: Span) -> Ty {
        // Not the name of the declaration, which is another type if the module is sealed.
        let name: Rc<str> = Rc::from(format!("{}~path", shown_path(path)));
        if !self.pending.iter().any(|p| p.name == name) {
            let info = SumInfo {
                name: name.clone(),
                n_params: args.len() as u32,
                variants: Vec::new(),
                body: Some(unknown()),
                variance: Vec::new(),
            };
            self.s.sums.insert(name.clone(), info);
            self.pending.push(Pending { name: name.clone(), path: path.to_vec(), args: args.len() });
        }
        mk(TyKind::Sum(name, args), sp)
    }

    /// Gives a meaning to the pending types whose modules have a type now, or to all of them.
    pub(super) fn settle_pending(&mut self, all: bool) {
        let ready = |c: &Self, p: &Pending| all || c.globals.contains_key(p.path[0].name.trim_start_matches(TOP));
        let (now, later): (Vec<Pending>, Vec<Pending>) = std::mem::take(&mut self.pending).into_iter().partition(|p| ready(self, p));
        self.pending = later;
        if now.is_empty() {
            return;
        }
        for p in now {
            let Some(m) = self.type_member(&p.path, false) else { continue };
            if m.params.len() != p.args {
                self.wrong_type_args(&p.name, m.params.len(), p.args, path_span(&p.path));
                continue;
            }
            let params: Vec<Ty> = (0..p.args).map(|i| mk(TyKind::Param(i as u32), DUMMY)).collect();
            self.s.sums.get_mut(&p.name).expect("registered above").body = Some(m.apply(&params));
        }
        self.s.forget_expansions();
        self.s.set_variances();
    }

    // ---- Opening and packing ---------------------------------------------------------------

    /// The type to use a value at: the hidden types of a module get a name of their own.
    pub(super) fn opened(&mut self, t: &Ty) -> Ty {
        if !self.s.packages.used {
            return t.clone();
        }
        self.open_type(t, true)
    }

    fn open_type(&mut self, t: &Ty, top: bool) -> Ty {
        match &t.kind {
            TyKind::Exists(_, body) => {
                let mut known = Vec::new();
                for (id, m) in Solver::hidden_members(t) {
                    let (new, member) = self.s.fresh_abstract(&m.name, &m.params, m.prov);
                    self.s.packages.levels.insert(new, self.body_level);
                    known.push((id, member));
                }
                let body = self.s.fill(body, &known);
                self.open_type(&body, false)
            }
            TyKind::Module(r) => {
                let fields = r.with_types(|x| self.open_type(x, false));
                if fields.fields.iter().zip(&r.fields).all(|(a, b)| Rc::ptr_eq(&a.ty, &b.ty)) {
                    return t.clone();
                }
                mk(TyKind::Module(fields), t.prov)
            }
            TyKind::Union(xs) => {
                if let Some(one) = self.one_package(xs) {
                    return self.open_type(&one, top);
                }
                let ys: Vec<Ty> = xs.iter().map(|x| self.open_type(x, top)).collect();
                if ys.iter().zip(xs).all(|(a, b)| Rc::ptr_eq(a, b)) { t.clone() } else { mk(TyKind::Union(ys), t.prov) }
            }
            TyKind::Sum(..) if top => match self.s.unfold(t) {
                Some(u) => {
                    let opened = self.open_type(&u, true);
                    if Rc::ptr_eq(&opened, &u) { t.clone() } else { opened }
                }
                None => t.clone(),
            },
            TyKind::Var(_) if top => {
                let mut sources: Vec<Ty> = Vec::new();
                for s in self.s.sources(t) {
                    if matches!(s.kind, TyKind::Unknown) {
                        return t.clone();
                    }
                    if !sources.iter().any(|o| self.s.is_sub(&s, o)) {
                        sources.push(s);
                    }
                }
                let all = match &sources[..] {
                    [one] => one.clone(),
                    _ => match self.one_package(&sources) {
                        Some(one) => one,
                        None => mk(TyKind::Union(sources), t.prov),
                    },
                };
                let opened = self.open_type(&all, true);
                if Rc::ptr_eq(&opened, &all) {
                    return t.clone();
                }
                // Whatever else reaches it has to be one of them too.
                let _ = self.s.constrain(t, &all);
                opened
            }
            _ => t.clone(),
        }
    }

    /// The type of `[make 1, make 2]`'s elements: modules that hide different types behind the
    /// same signature. `None` if there is more than one signature, or nothing is hidden.
    fn one_package(&mut self, xs: &[Ty]) -> Option<Ty> {
        let mut own: Vec<Vec<(u32, Rc<str>)>> = Vec::new();
        let opened: Vec<Ty> = xs.iter().map(|x| self.s.unfold(x).unwrap_or_else(|| x.clone())).collect();
        for x in &opened {
            let hidden = |m: &TypeMember| defines(m).filter(|id| self.s.packages.levels.contains_key(id)).map(|id| (id, m.name.clone()));
            own.push(record(x)?.types.iter().filter_map(hidden).collect());
        }
        // What all of them have is known.
        let shared: Vec<u32> = own[0].iter().map(|(id, _)| *id).filter(|id| own.iter().all(|o| o.iter().any(|(i, _)| i == id))).collect();
        let level = self.s.level.max(self.body_level);
        let mut kept: Vec<Ty> = Vec::new();
        for (x, mut own) in opened.into_iter().zip(own) {
            own.retain(|(id, _)| !shared.contains(id));
            let x = if own.is_empty() { x } else { self.s.repacked(&x, own, level) };
            if !kept.iter().any(|k| self.s.is_sub(&x, k)) {
                kept.retain(|k| !self.s.is_sub(k, &x));
                kept.push(x);
            }
        }
        let one = kept.pop()?;
        (kept.is_empty() && matches!(one.kind, TyKind::Exists(..))).then_some(one)
    }

    /// The level for the names of a pattern that takes `t` apart, if `t` was opened for it.
    pub(super) fn opened_scrutinee(&mut self, s: &Ty) -> Option<(Ty, u32)> {
        let open = self.opened(s);
        (!Rc::ptr_eq(&open, s)).then(|| (open, self.s.level.max(self.body_level)))
    }

    /// `opened`, for the value of a name: its hidden types are called `name.State`.
    pub(super) fn opened_as(&mut self, name: &str, t: &Ty) -> Ty {
        let t = self.opened(t);
        self.name_types(name, &t);
        t
    }

    fn name_types(&mut self, path: &str, t: &Ty) {
        if !self.s.packages.used || path.starts_with("__") {
            return;
        }
        let r = match &t.kind {
            TyKind::Module(r) => r,
            TyKind::Union(xs) => return xs.iter().for_each(|x| self.name_types(path, x)),
            _ => return,
        };
        for m in &r.types {
            if let Some(id) = defines(m).filter(|id| self.s.packages.levels.contains_key(id)) {
                self.s.packages.names.entry(id).or_insert_with(|| format!("{path}.{}", m.name));
            }
        }
        for f in &r.fields {
            self.name_types(&format!("{path}.{}", f.name), &f.ty);
        }
    }

    /// The type of `value : sig`: the signature, with the types that the value has.
    pub(super) fn ascribed(&mut self, found: &Ty, sig: &Ty) -> Ty {
        if !self.s.packages.used {
            return sig.clone();
        }
        let open = self.s.unfold(sig).unwrap_or_else(|| sig.clone());
        let Some(r) = record(&open).and_then(|_| self.module_of(found)) else { return sig.clone() };
        let Ok(filled) = self.s.instantiate_hidden(&open, &r) else { return sig.clone() };
        let Some(want) = record(&filled) else { return sig.clone() };
        let mut changed = !Rc::ptr_eq(&filled, &open);
        let mut fields = Vec::new();
        for f in &want.fields {
            let ty = match r.get(&f.name) {
                Some(has) if self.s.is_module(&f.ty) => self.ascribed(&has.ty, &f.ty),
                _ => f.ty.clone(),
            };
            changed |= !Rc::ptr_eq(&ty, &f.ty);
            fields.push(Field { ty, ..f.clone() });
        }
        if !changed {
            return sig.clone();
        }
        mk(TyKind::Module(Record { fields, ..want.clone() }), sig.prov)
    }

    /// `ascribed` for a value with a type declared on its own. `None` if that type says it all.
    pub(super) fn ascribed_def(&mut self, clauses: &[(&Item, &Def)], found: &Ty, declared: &Ty) -> Option<Ty> {
        if !self.s.packages.used || clauses[0].1.is_function() || is_open(declared) {
            return None;
        }
        let known = self.ascribed(found, declared);
        let open = matches!(self.s.unfold(declared).as_ref().unwrap_or(declared).kind, TyKind::Exists(..));
        (open || !Rc::ptr_eq(&known, declared)).then_some(known)
    }

    /// Whether `:>` can seal with this type.
    pub(super) fn require_signature(&mut self, t: &Ty, span: Span) {
        if self.s.is_module(t) || matches!(t.kind, TyKind::Unknown) {
            return;
        }
        let shown = self.s.display(t, true);
        self.diags.push(
            Diagnostic::error("$notASignature", format!("`:>` seals a module with a signature, and `{shown}` isn't one"), span)
                .with_label("not a signature")
                .with_help("use `:` to check a value against a type (`->` for the result of a function)"),
        );
    }

    /// Enters the body of a function or loop, which runs many times: the types it opens are
    /// new each time.
    pub(super) fn enter_body(&mut self) -> Option<Body> {
        if !self.s.packages.used {
            return None;
        }
        self.s.level += 1;
        Some(Body { outer: std::mem::replace(&mut self.body_level, self.s.level) })
    }

    pub(super) fn leave_body(&mut self, body: Option<Body>, span: Span) {
        if let Some(Body { outer }) = body {
            // The ones that `check` didn't see.
            self.report_escaped(0, span);
            self.s.level = self.body_level - 1;
            self.body_level = outer;
        }
    }

    /// The type of what a body returns, as seen from outside. Called after `leave_body`.
    pub(super) fn leaving(&mut self, t: Ty, span: Span) -> Ty {
        if !self.s.packages.used {
            return t;
        }
        self.returning = true;
        let t = self.s.extrude(&t, true, self.s.level, &mut HashMap::default());
        self.report_escaped(0, span);
        self.returning = false;
        t
    }

    /// Reports a value from outside a function that has to have a type from inside it.
    pub(super) fn report_escaped(&mut self, before: usize, span: Span) {
        let Some(t) = self.s.packages.escaped.get(before).cloned() else { return };
        self.s.packages.escaped.truncate(before);
        let shown = self.s.display(&t, true);
        if self.returning {
            let TyKind::Abstract(name, ..) = &t.kind else { return };
            let d = Diagnostic::error("$escapingType", format!("what this returns takes a `{shown}`, which nothing outside can be"), span)
                .with_label(format!("`{shown}` exists only inside the function"))
                .with_help(format!("return a module that has the type as well, as in `{{ {name} :: {shown}; … }}`"))
                .with_note("each time the function runs, the module it opens has a type of its own");
            return self.push_once(d);
        }
        let d = Diagnostic::error("$escapingType", format!("nothing from outside this function can be a `{shown}`"), span)
            .with_label(format!("this has to be a `{shown}`, a type that exists only inside the function"))
            .with_note("each time the function runs, the module it opens has a type of its own")
            .with_help("take the value from the same module, or take both in one module");
        self.push_once(d);
    }

    /// Why nothing is known about a value of an abstract type.
    pub(super) fn abstract_note(&self, t: &Ty) -> Option<String> {
        let TyKind::Abstract(..) = &t.kind else { return None };
        Some(format!("`{}` is abstract: only its module knows what it is", self.s.display(t, true)))
    }

    /// A note for a mismatch between abstract types.
    pub(super) fn mismatch_note(&self, found: &Ty, expected: &Ty) -> Option<String> {
        if let (TyKind::Abstract(a, x, _), TyKind::Abstract(b, y, _)) = (&found.kind, &expected.kind) {
            // Without names, nothing in the message tells the two apart.
            let unnamed = self.s.abstract_name(*x, a) == self.s.abstract_name(*y, b);
            let help = if unnamed { "; name a module to use it twice, as in `m := …`" } else { "" };
            return (a == b && x != y).then(|| format!("each module has its own `{a}`, even if they were made the same way{help}"));
        }
        self.abstract_note(found).or_else(|| self.abstract_note(expected))
    }
}
