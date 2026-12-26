//! Modules and signatures (M4; see DESIGN.md, "Modules").

use super::coverage::has_unknown;
use super::implicits::implicits_first;
use super::*;
use crate::FieldFact;
use milo_syntax::{bound_idents, bound_names, pun_expr};

/// The fields that the type around a module literal declares. They decide which members are
/// defined with `=`.
#[derive(Default)]
pub(super) struct Signature {
    fields: Vec<Field>,
    /// Fields that an unannotated parameter is read for. Nobody declared them, but the
    /// function's signature has them, so both operators are fine.
    used: Vec<Rc<str>>,
    /// Whether there is a declared type at all.
    declared: bool,
    /// Whether the type isn't known, so nothing can be said.
    unknown: bool,
}

/// Members of a module that are inferred together.
enum MemberGroup<'a> {
    Named(Group<'a>),
    Pattern(&'a Pat, &'a Item, &'a Def),
}

impl<'a> Group<'a> {
    fn copied(&self) -> Group<'a> {
        Group { clauses: self.clauses.clone(), given: self.given.clone(), taking: self.taking.clone(), ..*self }
    }
}

impl MemberGroup<'_> {
    fn names(&self) -> Vec<String> {
        match self {
            MemberGroup::Named(g) => vec![g.id.name.clone()],
            MemberGroup::Pattern(p, ..) => bound_names(p),
        }
    }
}

impl Checker {
    // ---- Signatures ----------------------------------------------------------------------

    /// The type of a signature member. In a named signature the type variables belong to the
    /// member: `map` in `Functor` works for any `'A`, whoever has the module.
    pub(super) fn member_type(&mut self, te: &TypeExpr, cx: &mut TvCtx) -> Ty {
        if !cx.named {
            return self.ty_of(te, cx);
        }
        let vars = std::mem::take(&mut cx.vars);
        let mode = std::mem::replace(&mut cx.mode, TvMode::Rigid);
        cx.named = false;
        let t = self.ty_of(te, cx);
        cx.named = true;
        cx.mode = mode;
        let own = std::mem::replace(&mut cx.vars, vars);
        let mut ids: Vec<u32> =
            own.values().filter_map(|v| if let TyKind::Skolem(_, id) = v.kind { Some(id) } else { None }).collect();
        if ids.is_empty() {
            return t;
        }
        ids.sort_unstable();
        mk(TyKind::Forall(ids.into(), t), te.span)
    }

    /// `A & B` where one of them is a signature: a module with the fields of both.
    pub(super) fn intersect_signatures(&mut self, xs: Vec<Ty>, sp: Span) -> Ty {
        let mut members = Vec::new();
        flatten_written(&xs, false, &mut members);
        let mut merged: Option<Ty> = None;
        let mut rest = Vec::new();
        for x in members {
            // A signature that contains itself is one all the same.
            let x = self.s.unfold(&x).unwrap_or(x);
            match &x.kind {
                TyKind::Module(_) | TyKind::Exists(..) => {
                    let all = match &merged {
                        Some(m) => self.intersect_types(m, &x, sp).expect("both are modules"),
                        None => x.clone(),
                    };
                    if matches!(all.kind, TyKind::Unknown) {
                        return all;
                    }
                    merged = Some(all);
                }
                TyKind::Unknown => return unknown(),
                _ => rest.push(x),
            }
        }
        let module = merged.expect("one is a signature");
        let module = match &module.kind {
            TyKind::Exists(ids, b) => mk(TyKind::Exists(ids.clone(), b.clone()), sp),
            _ => mk(TyKind::Module(record(&module).expect("a module").clone()), sp),
        };
        if rest.is_empty() {
            return module;
        }
        if let Some(other) = rest.iter().find(|x| !is_open(x)) {
            let (a, b) = (self.s.display(other, true), self.s.display(&module, true));
            self.empty_intersection(format!("nothing is both `{a}` and `{b}`"), sp, "this type has no values", None);
            return unknown();
        }
        // A type variable first: a value of it goes where the variable goes.
        rest.push(module);
        mk(TyKind::Inter(rest), sp)
    }

    fn empty_intersection(&mut self, msg: String, span: Span, label: &str, other: Option<Span>) {
        if self.diags.iter().any(|d| d.span == span && d.code == "$emptyIntersection") {
            return;
        }
        let mut d = Diagnostic::error("$emptyIntersection", msg, span).with_label(label);
        if let Some(other) = other {
            d = d.with_secondary(other, "and with this type here");
        }
        self.diags.push(d);
    }

    pub(super) fn intersect_records(&mut self, a: &Record, b: &Record) -> Record {
        let mut merged = merge_records(a, b);
        for f in &mut merged.fields {
            let (Some(x), Some(y)) = (a.get(&f.name), b.get(&f.name)) else { continue };
            f.ty = match (&x.ty.kind, &y.ty.kind) {
                _ if record(&x.ty).is_some() && record(&y.ty).is_some() => {
                    self.intersect_types(&x.ty, &y.ty, x.ty.prov).expect("both are modules")
                }
                _ if is_open(&x.ty) || is_open(&y.ty) || self.s.untestable(&x.ty).is_some() || self.s.untestable(&y.ty).is_some() => continue,
                _ => self.s.within(&x.ty, &y.ty),
            };
            if is_void(&f.ty) && !is_void(&x.ty) && !is_void(&y.ty) {
                let (p, q) = (self.s.display(&x.ty, true), self.s.display(&y.ty, true));
                self.empty_intersection(
                    format!("the field `{}` can't be both `{p}` and `{q}`", f.name),
                    y.ty.prov,
                    &format!("`{}` is `{q}` here", f.name),
                    Some(x.ty.prov),
                );
            }
        }
        merged
    }

    // ---- Module literals -----------------------------------------------------------------

    /// The type of `{ … }`. Its members see each other in any order, so they are inferred in
    /// groups, like the definitions of a file.
    pub(super) fn infer_module(&mut self, members: &[ModuleMember], sp: Span) -> Ty {
        self.let_mention(members);
        let wanted = self.wanted.take().and_then(|t| self.declared_module(&t, &mut Vec::new()));
        let puns: Vec<Option<Item>> = members.iter().map(pun_item).collect();
        let mut groups: Vec<MemberGroup<'_>> = Vec::new();
        let mut decls: HashMap<&str, &TypeExpr> = HashMap::default();
        for (m, pun) in members.iter().zip(&puns) {
            let item = match (m, pun) {
                (_, Some(item)) | (ModuleMember::Item(item), _) => item,
                _ => continue,
            };
            self.reject_expected_type(item);
            match &item.kind {
                ItemKind::Decl { name, ty } => {
                    decls.insert(&name.name, ty);
                }
                ItemKind::Def(def) => match (&def.lhs, groups.last_mut()) {
                    (DefLhs::Name(id), Some(MemberGroup::Named(g))) if g.id.name == id.name && !def.params.is_empty() => {
                        g.clauses.push((item, def));
                    }
                    (DefLhs::Name(id), _) => {
                        groups.push(MemberGroup::Named(Group { id, clauses: vec![(item, def)], declared: None, given: None, taking: None }));
                    }
                    (DefLhs::Pat(p), _) => groups.push(MemberGroup::Pattern(p, item, def)),
                },
                _ => {}
            }
        }
        let index: HashMap<String, usize> =
            groups.iter().enumerate().flat_map(|(i, g)| g.names().into_iter().map(move |n| (n, i))).collect();
        let deps: Vec<Vec<usize>> = groups
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let mut reads: Vec<String> = match g {
                    MemberGroup::Named(g) => g.clauses.iter().flat_map(|(_, d)| self.type_reads.values(reads_of_def(d))).collect(),
                    MemberGroup::Pattern(_, _, def) => self.type_reads.values(reads_of_def(def)),
                };
                if let MemberGroup::Named(g) = g {
                    reads.extend(decls.get(g.id.name.as_str()).iter().flat_map(|te| self.type_reads.values(reads_of_types([**te]))));
                }
                // A value's own name is the outer one.
                reads.iter().filter_map(|n| index.get(n).copied()).filter(|d| *d != i).collect()
            })
            .collect();
        for g in &mut groups {
            let MemberGroup::Named(g) = g else { continue };
            g.declared = decls.get(g.id.name.as_str()).copied();
            // What the others are defined with depends on what the literal is for.
            if g.declared.is_some() || g.clauses.iter().any(|(_, d)| d.ret.is_some()) {
                self.check_ops(&g.clauses, g.declared.map(|te| te.span));
            }
        }

        self.push();
        // The types come first, unless they come from the values of this module.
        let late = members.iter().any(|m| match m {
            ModuleMember::Type { global, .. } => self.type_reads.values_of(global).iter().any(|n| index.contains_key(n)),
            _ => false,
        });
        let mut types = if late { Vec::new() } else { self.types_of_literal(members) };
        if let Some(wanted) = wanted.filter(|_| !late) {
            let known = Record { types: types.clone(), ..Record::default() };
            let filled = self.s.instantiate_hidden(&wanted, &known).ok();
            for g in &mut groups {
                let MemberGroup::Named(g) = g else { continue };
                let ty = filled.as_ref().and_then(record).and_then(|r| r.get(&g.id.name)).map(|f| f.ty.clone());
                g.taking = ty.as_ref().map(|t| if let TyKind::Forall(_, b) = &t.kind { b } else { t }).filter(|t| !split_needs(t).0.is_empty()).cloned();
                g.given = ty.map(|t| self.s.open(&t));
            }
        }
        let mut own: HashMap<String, Ty> = HashMap::default();
        let implicits = self.implicit_scope();
        let all: Vec<&Item> = members.iter().filter_map(|m| if let ModuleMember::Item(i) = m { Some(i) } else { None }).collect();
        let candidates = match all.iter().any(|i| is_implicit(i)) {
            true => {
                let named = groups.iter().filter_map(|g| if let MemberGroup::Named(g) = g { Some(g.copied()) } else { None });
                self.member_implicits(&named.collect::<Vec<_>>(), &all)
            }
            false => Vec::new(),
        };
        let mut sccs = strongly_connected(&deps);
        if !candidates.is_empty() {
            sccs = implicits_first(sccs, &deps, &|i| groups[i].names().iter().any(|n| candidates.iter().any(|(c, _)| c == n)));
        }
        for scc in sccs {
            if let MemberGroup::Pattern(p, item, def) = &groups[scc[0]] {
                let binds = self.pattern_def(p, item, def);
                own.extend(binds.iter().cloned());
                self.bind_all(binds);
                continue;
            }
            let named = |i: &usize| match &groups[*i] {
                MemberGroup::Named(g) => Some(g.copied()),
                // `milo-hir` rejects a value that needs itself.
                MemberGroup::Pattern(..) => None,
            };
            let together: Vec<Group<'_>> = scc.iter().filter_map(named).collect();
            self.infer_member_candidates(&candidates, &together, false);
            let types = self.infer_local_groups(&together);
            self.infer_member_candidates(&candidates, &together, true);
            own.extend(together.iter().map(|g| g.id.name.clone()).zip(types));
        }
        if late {
            types = self.types_of_literal(members);
        }
        for m in members {
            if let ModuleMember::Type { name, global, ctor: true, private: false } = m {
                let value = self.ctor_value(global, name.span);
                own.insert(name.name.clone(), value);
            }
        }
        let mut spreads = Vec::new();
        for m in members {
            if let ModuleMember::Spread(e, _) = m {
                let t = self.infer(e);
                let t = self.opened(&t);
                spreads.push((e.span, self.spread_fields(e, &t)));
            }
        }
        self.leave_scope(implicits);
        self.pop();
        if spreads.iter().any(|(_, fields)| fields.is_none()) {
            return unknown();
        }
        self.reject_ambiguous(&spreads, &own, &types);
        for m in spreads.iter().flat_map(|(_, r)| r.iter().flat_map(|r| &r.types)) {
            if !types.iter().any(|t| t.name == m.name) {
                types.push(m.clone());
            }
        }

        // Fields keep the place where they first appear, so `{ ..p; x := 1 }` looks like `p`.
        let mut fields: Vec<Field> = Vec::new();
        let mut facts: Vec<FieldFact> = Vec::new();
        let mut add = |f: Field, spread: Option<usize>| {
            if !fields.iter().any(|g| g.name == f.name) {
                facts.push(FieldFact { name: f.name.to_string(), spread, optional: f.optional });
                fields.push(f);
            }
        };
        // A private member is only for the others.
        let private = private_names(members);
        for name in private.keys() {
            own.remove(name);
        }
        let mine = |name: &str| own.get(name).map(|ty| Field { name: Rc::from(name), optional: false, ty: ty.clone() });
        let mut next = 0;
        for (m, pun) in members.iter().zip(&puns) {
            match (m, pun) {
                (ModuleMember::Spread(..), _) => {
                    for f in spreads[next].1.iter().flat_map(|r| &r.fields) {
                        match mine(&f.name) {
                            Some(own) => add(own, None),
                            None => add(f.clone(), Some(next)),
                        }
                    }
                    next += 1;
                }
                (ModuleMember::Type { name, ctor: true, .. }, _) => mine(&name.name).into_iter().for_each(|f| add(f, None)),
                (_, Some(item)) | (ModuleMember::Item(item), _) => {
                    for name in defined_names(item) {
                        mine(&name).into_iter().for_each(|f| add(f, None));
                    }
                }
                _ => {}
            }
        }
        if !spreads.is_empty() {
            self.facts.modules.insert(sp, facts);
        }
        mk(TyKind::Module(Record { fields, types, exact: true, declared: false }), sp)
    }

    /// The types of a literal can mention the type variables of the definitions around it.
    pub(super) fn let_mention(&mut self, members: &[ModuleMember]) {
        if !self.type_vars.is_empty() {
            let vars = Rc::new(self.type_vars.clone());
            for m in members {
                if let ModuleMember::Type { global, .. } = m {
                    self.mentions.insert(global.clone(), vars.clone());
                }
            }
        }
    }

    /// The types that a module literal declares for others to see.
    pub(super) fn types_of_literal(&mut self, members: &[ModuleMember]) -> Vec<TypeMember> {
        let mut types: Vec<TypeMember> = Vec::new();
        for m in members {
            let ModuleMember::Type { name, global, private: false, .. } = m else { continue };
            // `Ticket ::= Ticket Int` is one type.
            if !types.iter().any(|t| *t.name == *name.name) {
                types.push(self.declared_type(name, global));
            }
        }
        types
    }

    /// `infer_literal`, for a value whose type is written.
    pub(super) fn infer_literal_as(&mut self, e: &Expr, wanted: Option<&Ty>) -> Ty {
        self.want(e, wanted);
        self.infer_literal(e)
    }

    /// Says what the modules in `e` are for, which gives their members their types.
    pub(super) fn want(&mut self, e: &Expr, wanted: Option<&Ty>) {
        let has_some = |e: &Expr| {
            matches!(
                unwrap_parens(e).kind,
                ExprKind::Module { .. } | ExprKind::Block { .. } | ExprKind::If { .. } | ExprKind::Case { .. } | ExprKind::With { .. } | ExprKind::List { .. }
            )
        };
        self.wanted = wanted.filter(|_| has_some(e)).cloned();
    }

    /// The fields and types that `{ ..e }` copies: the ones its type shows. `None` if its type isn't
    /// known.
    fn spread_fields(&mut self, e: &Expr, whole: &Ty) -> Option<Record> {
        let sources = self.s.sources(whole);
        let mut common: Option<Record> = None;
        for t in &sources {
            let open = self.s.unfold(t);
            let found = match &open.as_ref().unwrap_or(t).kind {
                TyKind::Module(r) => r.clone(),
                TyKind::Void => continue,
                TyKind::Inter(xs) if xs.iter().any(|x| matches!(x.kind, TyKind::Module(_))) => {
                    let mut all = Record::default();
                    for r in xs.iter().filter_map(record) {
                        all.fields.extend(r.fields.iter().cloned());
                        all.types.extend(r.types.iter().cloned());
                    }
                    all
                }
                TyKind::Unknown => {
                    // Nothing says what it is, as opposed to something not covered yet.
                    if !self.s.has_values(whole) {
                        self.unknown_spread(e);
                    }
                    return None;
                }
                _ => {
                    let shown = self.s.display(t, true);
                    self.diags.push(
                        Diagnostic::error("$typeMismatch", format!("`..` copies the fields of a module, not of `{shown}`"), e.span)
                            .with_label(format!("this is `{shown}`")),
                    );
                    return None;
                }
            };
            // Of several possible modules, only what they all have is in the type.
            common = Some(match common {
                None => found,
                Some(before) => {
                    let both = |f: Field| {
                        let g = found.get(&f.name)?;
                        let ty = if Rc::ptr_eq(&f.ty, &g.ty) {
                            f.ty.clone()
                        } else {
                            mk(TyKind::Union(vec![f.ty.clone(), g.ty.clone()]), f.ty.prov)
                        };
                        Some(Field { optional: f.optional || g.optional, ty, ..f })
                    };
                    let same = |m: &TypeMember| {
                        found.get_type(&m.name).is_some_and(|n| self.s.is_sub(&m.ty, &n.ty) && self.s.is_sub(&n.ty, &m.ty))
                    };
                    Record {
                        types: before.types.into_iter().filter(same).collect(),
                        fields: before.fields.into_iter().filter_map(both).collect(),
                        ..Record::default()
                    }
                }
            });
        }
        common
    }

    fn unknown_spread(&mut self, e: &Expr) {
        let mut d = Diagnostic::error("$unknownSpread", "the fields to copy aren't known here", e.span)
            .with_label("nothing says what this module has")
            .with_note("`..` copies the fields that the type shows, so it needs the type");
        if let ExprKind::Ident(name) = &e.kind {
            d = d.with_help(format!("annotate the parameter with the fields to keep, as in `({name}: {{ x: Int; y: Int }})`"));
        }
        self.diags.push(d);
    }

    fn reject_ambiguous(&mut self, spreads: &[(Span, Option<Record>)], own: &HashMap<String, Ty>, types: &[TypeMember]) {
        let mut from: HashMap<Rc<str>, (Span, &TypeMember)> = HashMap::default();
        for (span, r) in spreads {
            for m in r.iter().flat_map(|r| &r.types).filter(|m| !types.iter().any(|t| t.name == m.name)) {
                let Some((before, other)) = from.insert(m.name.clone(), (*span, m)) else { continue };
                // A type of the same name that is the same type is no choice to make.
                if self.s.is_sub(&m.ty, &other.ty) && self.s.is_sub(&other.ty, &m.ty) {
                    continue;
                }
                self.diags.push(
                    Diagnostic::error("$ambiguousField", format!("both of these modules have a type `{}`", m.name), *span)
                        .with_label(format!("this has `{}`", m.name))
                        .with_secondary(before, "and so does this")
                        .with_help(format!("say which one to keep, as in `{0} :: first.{0}`", m.name)),
                );
            }
        }
        let mut from: HashMap<Rc<str>, Span> = HashMap::default();
        for (span, r) in spreads {
            // The type of a constructor says it already.
            let fields = r.iter().flat_map(|r| &r.fields).filter(|f| !is_type_name(&f.name));
            for f in fields.filter(|f| !own.contains_key(&*f.name)) {
                let Some(before) = from.insert(f.name.clone(), *span) else { continue };
                self.diags.push(
                    Diagnostic::error("$ambiguousField", format!("both of these modules have a field `{}`", f.name), *span)
                        .with_label(format!("this has `{}`", f.name))
                        .with_secondary(before, "and so does this")
                        .with_help(format!("say which one to keep, as in `{0} := first.{0}`", f.name)),
                );
            }
        }
    }

    // ---- Fields --------------------------------------------------------------------------

    pub(super) fn read_field(&mut self, target: &Expr, field: &Ident) -> Ty {
        let t = self.infer(target);
        let t = self.opened(&t);
        if let TyKind::Module(r) = &self.s.unfold(&t).as_ref().unwrap_or(&t).kind {
            if let Some(f) = r.get(&field.name).filter(|f| !f.optional) {
                let ty = self.s.open(&f.ty);
                let ty = self.opened(&ty);
                self.note(field.span, &ty);
                return ty;
            }
        }
        let result = self.fresh(field.span);
        let wanted = Field { name: Rc::from(field.name.as_str()), optional: false, ty: result.clone() };
        let wanted = mk(TyKind::Module(Record { fields: vec![wanted], exact: false, declared: false, ..Record::default() }), field.span);
        self.note(field.span, &result);
        match self.s.constrain(&t, &wanted) {
            // A function that takes implicits is given them here, wherever the module comes from.
            Ok(()) => match &self.s.sources(&result)[..] {
                [t] if matches!(t.kind, TyKind::Needs(..)) => t.clone(),
                _ => result,
            },
            Err(m) => {
                let d = match &m.kind {
                    MismatchKind::Types | MismatchKind::Arity { .. } => {
                        let (whole, part) = (self.s.display(&t, true), self.s.display(&m.found, true));
                        let mut d = Diagnostic::error("$notAModule", format!("`{part}` has no fields"), field.span)
                            .with_label(format!("`{}` is a field to read from a module", field.name))
                            .with_secondary(target.span, format!("this is `{whole}`"));
                        if let Some(note) = self.abstract_note(&m.found) {
                            d = d.with_note(note);
                        }
                        if is_failure(&m.found) {
                            d = d.with_help("unwrap it first: `?` passes the failure on, and `?? default` replaces it");
                        } else if let Some(help) = self.match_first(&t, &field.name) {
                            d = d.with_help(help);
                        }
                        d
                    }
                    MismatchKind::MissingField(_) if is_type_name(&field.name) => {
                        let (whole, found) = (self.s.display(&t, true), self.s.unfold(&m.found).unwrap_or(m.found.clone()));
                        let r = record(&found).cloned().unwrap_or_default();
                        let at = super::packages::expr_path(target).unwrap_or(whole);
                        self.no_such_ctor(&at, field, &r)
                    }
                    kind => {
                        let d = self.field_problem(&t, &m, field.span);
                        match kind {
                            MismatchKind::OptionalField(name) => d.with_help(format!(
                                "take it out with a pattern that says what to do without it: `{{ {name} := … }}` gives a default, and `{{ {name}?: T }}` an `Option`"
                            )),
                            _ => d,
                        }
                    }
                };
                self.diags.push(d);
                unknown()
            }
        }
    }

    /// The modules that `t` can be, if it can be several things.
    fn modules_in(&self, t: &Ty) -> Vec<Ty> {
        self.s.sources(t).iter().map(|x| self.s.unfold(x).unwrap_or_else(|| x.clone())).filter(|x| record(x).is_some()).collect()
    }

    /// What to do when only some of the things that `t` can be have the field.
    fn match_first(&self, t: &Ty, name: &str) -> Option<String> {
        let modules = self.modules_in(t);
        let types: Vec<&Ty> = modules.iter().filter_map(|m| record(m)?.get(name)).map(|f| &f.ty).collect();
        if types.is_empty() {
            return None;
        }
        if types.iter().any(|t| self.s.untestable(t).is_some()) {
            return Some("match on it first, by a field that tells the modules apart, such as `kind: $circle`".into());
        }
        let mut shown: Vec<String> = types.iter().map(|t| self.s.display(t, true)).collect();
        shown.dedup();
        Some(format!("match on it first: the pattern `{{ {name}: {} }}` takes the modules that have `{name}`", shown.join(" | ")))
    }

    /// The diagnostic for a field that is read from one of several modules, and that this one
    /// lacks.
    fn missing_in_some(&self, modules: &[Ty], whole: &Ty, name: &str, span: Span, needed: Span) -> Diagnostic {
        let lacking: Vec<String> =
            modules.iter().filter(|m| record(m).is_some_and(|r| r.get(name).is_none())).map(|m| self.s.display(m, true)).collect();
        let all = lacking.len() == modules.len();
        let title = match all {
            true => format!("none of these modules has a field `{name}`"),
            false => format!("only some of these modules have the field `{name}`"),
        };
        let mut d = Diagnostic::error("$missingField", title, span);
        d = match &lacking[..] {
            _ if all => d.with_label("not a field of any of them"),
            [one] => d.with_label(format!("`{one}` has no `{name}`")),
            [one, other] => d.with_label(format!("`{one}` and `{other}` have no `{name}`")),
            [one, rest @ ..] => d.with_label(format!("`{one}` and {} others have no `{name}`", rest.len())),
            [] => d,
        };
        if needed != span {
            d = d.with_secondary(needed, "it is needed here");
        }
        if let Some(help) = self.match_first(whole, name) {
            return d.with_help(help);
        }
        // Only a field that they all have can be read.
        let records: Vec<&Record> = modules.iter().filter_map(record).collect();
        let shared = records[0].fields.iter().map(|f| &*f.name).filter(|n| records.iter().all(|r| r.get(n).is_some_and(|f| !f.optional)));
        match closest_match(name, shared).filter(|_| needed == span) {
            Some(best) => d.with_suggestion(span, best, format!("did you mean `{best}`?")),
            None => d,
        }
    }

    /// The diagnostic for a module that lacks a field, or may lack it.
    pub(super) fn field_problem(&mut self, whole: &Ty, m: &Mismatch, span: Span) -> Diagnostic {
        let (outer, found) = (self.s.display(whole, true), self.s.display(&m.found, true));
        let (has, wants) = (self.s.unfold(&m.found), self.s.unfold(&m.expected));
        let (has, wants) = (has.as_ref().unwrap_or(&m.found), wants.as_ref().unwrap_or(&m.expected));
        let names: Vec<String> = match record(has) {
            Some(r) => r.fields.iter().map(|f| f.name.to_string()).collect(),
            _ => Vec::new(),
        };
        // Where the field is asked for: a `.name`, or a written type.
        let wanted = record(wants);
        let needed = |name: &str| {
            let declared = wanted.filter(|r| r.declared).and_then(|r| r.get(name)).map(|f| f.ty.prov);
            declared.unwrap_or(m.expected.prov)
        };
        let at = |name: &str| m.path.iter().map(|p| &**p).chain([name]).collect::<Vec<_>>().join(".");
        let several = Some(self.modules_in(whole)).filter(|ms| m.path.is_empty() && ms.len() > 1);
        let mut d = match &m.kind {
            MismatchKind::Impure(_) => unreachable!("`report` says what isn't pure"),
            MismatchKind::OptionalField(name) => {
                let mut d = Diagnostic::error("$optionalField", format!("the field `{}` may be absent", at(name)), span);
                d = if needed(name) == span {
                    d.with_label(format!("`{name}` is optional in this module"))
                } else {
                    d.with_label(format!("`{name}` is optional in `{found}`")).with_secondary(needed(name), "it is needed here")
                };
                if let Some(r) = record(has) {
                    if let Some(f) = r.get(name).filter(|f| f.ty.prov != DUMMY) {
                        d = d.with_secondary(f.ty.prov, format!("declared as `{name}?` here"));
                    }
                }
                d
            }
            MismatchKind::HiddenField(name) => {
                Diagnostic::error("$hiddenField", format!("this module might hide a `{}` of any type", at(name)), span)
                    .with_label(format!("the type `{found}` doesn't mention `{name}`"))
                    .with_secondary(needed(name), format!("`{name}` would be read from it here"))
                    .with_note("a type lists what a module has at least, so the module can have more fields than it shows")
                    .with_help(format!("mention `{name}?` in its type, or copy only what the type shows with `{{ ..value }}`"))
            }
            MismatchKind::MissingField(name) if several.is_some() => {
                self.missing_in_some(&several.unwrap_or_default(), whole, name, span, needed(name))
            }
            MismatchKind::MissingField(name) => {
                let mut d = Diagnostic::error("$missingField", format!("`{found}` has no field `{name}`"), span);
                if needed(name) == span {
                    d = d.with_label("not one of its fields");
                    if let Some(best) = closest_match(name, names.iter().map(String::as_str)).map(str::to_string) {
                        d = d.with_suggestion(span, best.clone(), format!("did you mean `{best}`?"));
                    }
                } else {
                    d = d.with_label(format!("`{}` is missing here", at(name))).with_secondary(needed(name), "it is needed here");
                }
                d
            }
            MismatchKind::MissingType(name) => {
                let mut d = Diagnostic::error("$missingField", format!("`{found}` has no type `{name}`"), span)
                    .with_label(format!("the type `{}` is missing here", at(name)));
                if let Some(m) = wanted.and_then(|r| r.get_type(name)) {
                    d = d.with_secondary(m.prov, "it is needed here");
                }
                d
            }
            MismatchKind::TypeMember(name) => {
                let mut d = Diagnostic::error("$typeMismatch", format!("the type `{}` is `{found}`, not `{}`", at(name), self.s.display(&m.expected, true)), span)
                    .with_label(format!("`{name}` is `{found}` in this module"));
                if m.expected.prov != DUMMY {
                    d = d.with_secondary(m.expected.prov, "a different type is needed here");
                }
                if let Some(note) = self.mismatch_note(&m.found, &m.expected) {
                    d = d.with_note(note);
                }
                return d;
            }
            MismatchKind::Types | MismatchKind::Arity { .. } => unreachable!("not about a field"),
        };
        if outer != found {
            d = d.with_note(format!("the whole type is `{outer}`"));
        }
        d
    }

    // ---- Module patterns -----------------------------------------------------------------

    /// The module that a pattern accepts. See `pat_ty`.
    ///
    /// `{ port: Int = 80 }` accepts `{ port?: Int }` and binds an `Int`: a default is what
    /// makes a field optional.
    pub(super) fn module_pat_ty(&mut self, fields: &[ModulePatField], sp: Span, binds: &mut Vec<(String, Ty)>, tv: &mut TvCtx) -> Ty {
        let mut accepted: Vec<Field> = Vec::new();
        for f in fields {
            let at = f.name.span;
            let written = f.ty.as_ref().map(|te| self.ty_of(te, tv));
            let ty = match (written, &f.default) {
                (Some(t), None) => t,
                (None, None) => {
                    self.untested_names.insert(at, f.name.name.clone());
                    self.fresh(at)
                }
                (written, Some(d)) => self.default_type(f, d, written, binds, tv),
            };
            let bound = if f.optional && f.default.is_none() {
                mk(TyKind::Sum(Rc::from("Option"), vec![ty.clone()]), at)
            } else {
                ty.clone()
            };
            self.note(at, &bound);
            binds.push((f.bind.name.clone(), bound));
            accepted.push(Field { name: Rc::from(f.name.name.as_str()), optional: f.may_be_absent(), ty });
        }
        let t = mk(TyKind::Module(Record { fields: accepted, exact: false, declared: true, ..Record::default() }), sp);
        let untested: Vec<Rc<str>> = fields.iter().filter(|f| f.ty.is_none()).map(|f| Rc::from(f.name.name.as_str())).collect();
        if !untested.is_empty() {
            self.untested.push((t.clone(), untested));
        }
        t
    }

    /// Checks a default and returns the type of its field. It sees the names before it.
    fn default_type(&mut self, f: &ModulePatField, d: &FieldDefault, written: Option<Ty>, binds: &[(String, Ty)], tv: &TvCtx) -> Ty {
        self.check_op(&format!("`{}`", f.name.name), d.op, d.op_span, f.ty.as_ref().map(|te| te.span));
        self.push();
        self.bind_all(binds.to_vec());
        let found = self.infer_literal(&d.value);
        self.pop();
        self.check_definition_ops(&d.value, written.as_ref());
        let (Some(ty), Some(te)) = (written, &f.ty) else {
            // `todo` fits any type, so it doesn't say which one the field has.
            if is_void(&found) {
                return self.fresh(f.name.span);
            }
            let sum = match &found.kind {
                TyKind::AtomLit(_) => Some(None),
                TyKind::Ctor(c, xs) if xs.is_empty() => {
                    let owner = self.s.ctors.get(c).and_then(|i| i.owner.clone());
                    Some(owner.filter(|o| self.s.sums[o].n_params == 0))
                }
                _ => None,
            };
            if let Some(sum) = sum {
                let fix = Span { start: f.name.span.end, end: d.op_span.end, ..d.op_span };
                self.narrow_defaults.insert(found.prov, (f.name.name.clone(), fix, sum));
            }
            // `a + 1` is an `Int` for callers too, not something with an `Int` in it.
            let known = self.closed(&found, &self.inputs());
            return if is_open(&known) || has_unknown(&known) { found } else { known };
        };
        if self.check_value(&d.value, &found, &ty, Ctx::Annotation(te.span)) {
            self.check_generic_default(te, &ty, &found, d, tv);
        }
        ty
    }

    /// `{ x: 'T = 0 }`: callers choose `'T`, so a default has to fit all of them.
    fn check_generic_default(&mut self, te: &TypeExpr, ty: &Ty, found: &Ty, d: &FieldDefault, tv: &TvCtx) {
        let mut names = Vec::new();
        type_vars(te, &mut names);
        let vars: Vec<(&str, Ty)> = names.into_iter().filter_map(|n| Some((n, tv.vars.get(n)?.clone()))).collect();
        if vars.is_empty() || is_void(found) {
            return;
        }
        let saved = self.s.save();
        let mut rigid = TvCtx::rigid();
        let mut fits = true;
        for (name, var) in &vars {
            let one = TypeExpr { kind: TypeKind::Var { name: name.to_string(), args: Vec::new() }, span: te.span };
            let any = self.ty_of(&one, &mut rigid);
            fits &= self.s.constrain(var, &any).is_ok() && self.s.constrain(&any, var).is_ok();
        }
        fits = fits && self.s.constrain(found, ty).is_ok();
        self.s.restore(saved);
        if fits {
            return;
        }
        let shown = self.s.display(found, true);
        let list = vars.iter().map(|(n, _)| format!("`'{n}`")).collect::<Vec<_>>().join(" and ");
        self.diags.push(
            Diagnostic::error("$typeMismatch", format!("this default doesn't fit every {list}"), d.value.span)
                .with_label(format!("this is `{shown}`"))
                .with_secondary(te.span, format!("callers choose {list}"))
                .with_note("a default is used whatever the type variables stand for")
                .with_help("write the type of the default, or take an `Option` with `?:` and no default"),
        );
    }

    /// Whether a call can leave out a last argument of type `t`: every field is optional.
    pub(super) fn takes_options(&self, t: &Ty) -> bool {
        let mut modules = 0;
        self.only_options(t, &mut Vec::new(), &mut modules) && modules > 0
    }

    fn only_options(&self, t: &Ty, seen: &mut Vec<VarId>, modules: &mut usize) -> bool {
        if let Some(u) = self.s.unfold(t) {
            return self.only_options(&u, seen, modules);
        }
        match &t.kind {
            TyKind::Module(r) => {
                *modules += 1;
                !r.fields.is_empty() && r.fields.iter().all(|f| f.optional)
            }
            TyKind::Union(xs) | TyKind::Inter(xs) => xs.iter().all(|x| self.only_options(x, seen, modules)),
            TyKind::Var(v) => {
                if seen.contains(v) {
                    return true;
                }
                seen.push(*v);
                if self.options.contains(v) {
                    *modules += 1;
                }
                self.s.vars[v.0 as usize].upper.iter().all(|u| self.only_options(u, seen, modules))
            }
            _ => false,
        }
    }

    /// The type of a function inside its own definition. If its last parameter is a pattern of
    /// options, that is already known, so its own calls can leave them out too.
    pub(super) fn recursive_type(&mut self, clauses: &[(&Item, &Def)], span: Span) -> Ty {
        let needs = self.prepare_needs(clauses[0].1);
        let params = &clauses[0].1.params;
        let options = |p: &Pat| matches!(&p.kind, PatKind::Module(fs) if !fs.is_empty() && fs.iter().all(|f| f.may_be_absent()));
        if params.len() < 2 || !params.last().is_some_and(options) {
            return needing(self.fresh(span), needs);
        }
        let ps: Vec<Ty> = params.iter().map(|p| self.fresh(p.span)).collect();
        if let Some(TyKind::Var(v)) = ps.last().map(|p| &p.kind) {
            self.options.insert(*v);
        }
        let r = self.fresh(span);
        needing(mk(TyKind::Fn(ps, r), span), needs)
    }

    /// Checks that a pattern made of modules, tuples and binders matches every value of `s`,
    /// reporting a field at its place in the pattern.
    pub(super) fn check_structure(&mut self, s: &Ty, accepted: &Ty, pat: &Pat) -> bool {
        let Err(m) = self.s.constrain(s, accepted) else { return true };
        let (MismatchKind::MissingField(name) | MismatchKind::OptionalField(name)) = &m.kind else {
            self.report(s, accepted, m, pat.span, Ctx::Pattern);
            return false;
        };
        let wanted = self.s.unfold(&m.expected).unwrap_or_else(|| m.expected.clone());
        let field = match &wanted.kind {
            TyKind::Module(r) => pattern_field(pat, name, r.get(name).map(|f| f.ty.prov)),
            _ => None,
        };
        let Some(field) = field else {
            self.report(s, accepted, m, pat.span, Ctx::Pattern);
            return false;
        };
        let at = field.name.span;
        // As if the pattern had read the field with `.name`.
        let part = Record { fields: vec![Field { name: name.clone(), optional: false, ty: unknown() }], exact: false, declared: false, ..Record::default() };
        let part = Mismatch { expected: mk(TyKind::Module(part), at), ..m.clone() };
        let mut d = self.field_problem(s, &part, at);
        if matches!(m.kind, MismatchKind::OptionalField(_)) {
            d = match &field.ty {
                Some(te) => d.with_suggestion(Span { start: at.end, end: te.span.start, ..at }, "?: ", "bind an `Option`"),
                None => d,
            };
            d = d.with_help(format!("say what to do without it: `{name} := …` gives a default, and `{name}?: T` binds an `Option`"));
        }
        self.diags.push(d);
        false
    }

    // ---- `=` and `:=` --------------------------------------------------------------------

    /// Infers `e`. If it is a module literal, the caller checks how its members are defined,
    /// because that depends on what the literal is for.
    pub(super) fn infer_literal(&mut self, e: &Expr) -> Ty {
        let ExprKind::Module { members } = &e.kind else { return self.infer(e) };
        let t = self.infer_module(members, e.span);
        self.note(e.span, &t);
        t
    }

    /// `check_member_ops` for the right side of a definition with the type `declared`.
    pub(super) fn check_definition_ops(&mut self, e: &Expr, declared: Option<&Ty>) {
        if let ExprKind::Module { members } = &e.kind {
            let signature = declared.map(|t| self.signature(t)).unwrap_or_default();
            self.check_member_ops(members, &signature);
        }
    }

    /// The same for an argument of a parameter with the type `param`.
    pub(super) fn check_literal_ops(&mut self, e: &Expr, param: &Ty) {
        self.check_definition_ops(e, Some(param));
    }

    fn signature(&self, t: &Ty) -> Signature {
        let mut sig = Signature::default();
        self.collect_signature(t, &mut Vec::new(), &mut sig);
        sig
    }

    fn collect_signature(&self, t: &Ty, seen: &mut Vec<VarId>, sig: &mut Signature) {
        if let Some(u) = self.s.unfold(t) {
            return self.collect_signature(&u, seen, sig);
        }
        match &t.kind {
            TyKind::Exists(_, b) => self.collect_signature(b, seen, sig),
            TyKind::Module(r) if r.declared => {
                sig.declared = true;
                sig.fields.extend(r.fields.iter().cloned());
            }
            TyKind::Module(r) => sig.used.extend(r.fields.iter().map(|f| f.name.clone())),
            TyKind::Union(xs) | TyKind::Inter(xs) => xs.iter().for_each(|x| self.collect_signature(x, seen, sig)),
            TyKind::Var(v) if !seen.contains(v) => {
                seen.push(*v);
                // A function's own options, before its type is known.
                sig.unknown |= self.options.contains(v);
                self.s.vars[v.0 as usize].upper.iter().for_each(|u| self.collect_signature(u, seen, sig));
            }
            TyKind::Forall(_, b) | TyKind::Filter(b, _) => self.collect_signature(b, seen, sig),
            // One of several patterns: it may match, but nothing has to have its fields.
            TyKind::When(b, _) => {
                let mut maybe = Signature::default();
                self.collect_signature(b, seen, &mut maybe);
                sig.used.extend(maybe.fields.into_iter().map(|f| f.name).chain(maybe.used));
                sig.unknown |= maybe.unknown;
            }
            // A literal isn't one of those anyway.
            TyKind::Unknown | TyKind::Abstract(..) => sig.unknown = true,
            _ => {}
        }
    }

    /// `=` is for the members that a signature declares, and `:=` for the others.
    pub(super) fn check_member_ops(&mut self, members: &[ModuleMember], sig: &Signature) {
        if sig.unknown {
            return;
        }
        let decls: HashSet<&str> = members
            .iter()
            .filter_map(|m| match m {
                ModuleMember::Item(Item { kind: ItemKind::Decl { name, .. }, .. }) => Some(name.name.as_str()),
                _ => None,
            })
            .collect();
        for m in members {
            let (id, def) = match m {
                ModuleMember::Item(Item { kind: ItemKind::Def(def), .. }) => match &def.lhs {
                    DefLhs::Name(id) => (id, Some(def)),
                    _ => continue,
                },
                ModuleMember::Pun { name, .. } => (name, None),
                _ => continue,
            };
            // Its own annotation decides, and is checked with the definition.
            if decls.contains(id.name.as_str()) || def.is_some_and(|d| d.ret.is_some()) {
                continue;
            }
            let field = sig.fields.iter().find(|f| *f.name == *id.name);
            let used = sig.used.iter().any(|n| **n == *id.name);
            match (field, def.map(|d| (d.op, d.op_span))) {
                (Some(f), Some((DefOp::Infer, op))) => {
                    let d = Diagnostic::error(
                        "$wrongDefinitionOperator",
                        format!("`{}` is declared by the signature, so it is defined with `=`", id.name),
                        op,
                    )
                    .with_label("this infers a new type")
                    .with_secondary(f.ty.prov, format!("the type of `{}` is declared here", id.name))
                    .with_suggestion(op, "=", "check it against the declared type");
                    self.diags.push(d);
                }
                (None, Some((DefOp::Check, op))) if !used => self.undeclared_member(id, Some(op), sig, members),
                (None, None) if sig.declared && !used => self.undeclared_member(id, None, sig, members),
                _ => {}
            }
        }
    }

    /// A member defined with `=` (or a pun, without an operator) that no signature declares.
    fn undeclared_member(&mut self, id: &Ident, op: Option<Span>, sig: &Signature, members: &[ModuleMember]) {
        if !sig.declared {
            return self.undeclared(&format!("`{}`", id.name), op.expect("only a definition"));
        }
        let mut d = Diagnostic::error("$wrongDefinitionOperator", format!("the signature doesn't declare `{}`", id.name), id.span)
            .with_label("not one of the declared fields");
        let known = sig.fields.iter().map(|f| &*f.name).filter(|n| member_span(members, n).is_none());
        d = match (closest_match(&id.name, known).map(str::to_string), op) {
            (Some(best), _) => d.with_suggestion(id.span, best.clone(), format!("did you mean `{best}`?")),
            (None, Some(op)) => d.with_suggestion(op, ":=", "define an extra field with `:=`"),
            (None, None) => d.with_help(format!("write `{0} := …` to add a field that isn't declared", id.name)),
        };
        if let (Some(_), Some(_)) = (op, d.suggestions.first()) {
            d = d.with_note("`=` checks a member against the signature, and `:=` adds one that it doesn't have");
        }
        self.diags.push(d);
    }

    fn undeclared(&mut self, what: &str, op: Span) {
        self.diags.push(
            Diagnostic::error("$wrongDefinitionOperator", format!("{what} has no declared type, so it is defined with `:=`"), op)
                .with_label("this checks against a type that isn't there")
                .with_suggestion(op, ":=", "infer the type"),
        );
    }

    /// The operator of a definition: `=` if it has a declared type, else `:=`. `declared` is a
    /// declaration on its own (`f: Int -> Int`).
    pub(super) fn check_ops(&mut self, clauses: &[(&Item, &Def)], declared: Option<Span>) {
        let first = clauses[0].1;
        for (_, def) in clauses {
            let what = match &def.lhs {
                DefLhs::Name(id) => format!("`{}`", id.name),
                DefLhs::Pat(_) => "this".to_string(),
            };
            let ty = declared.or(def.ret.as_ref().or(first.ret.as_ref()).map(|(_, te)| te.span));
            self.check_op(&what, def.op, def.op_span, ty);
        }
    }

    fn check_op(&mut self, what: &str, op: DefOp, op_span: Span, ty: Option<Span>) {
        match (op, ty) {
            (DefOp::Check, None) => self.undeclared(what, op_span),
            (DefOp::Infer, Some(ty)) => self.diags.push(
                Diagnostic::error(
                    "$wrongDefinitionOperator",
                    format!("{what} has a declared type, so it is defined with `=`"),
                    op_span,
                )
                .with_label("this infers a new type")
                .with_secondary(ty, "its type is declared here")
                .with_suggestion(op_span, "=", "check it against the declared type"),
            ),
            _ => {}
        }
    }

    // ---- Checking a literal ---------------------------------------------------------------

    /// `check` for the value of `e`. Problems with a module literal are reported at its
    /// members.
    pub(super) fn check_value(&mut self, e: &Expr, found: &Ty, expected: &Ty, ctx: Ctx<'_>) -> bool {
        if let (ExprKind::Module { members }, TyKind::Module(r)) = (&unwrap_parens(e).kind, &found.kind) {
            if let Some(wanted) = self.declared_module(expected, &mut Vec::new()) {
                let Some(wanted) = self.check_types(e, members, r, &wanted) else { return false };
                if !self.check_members(e, members, r, &wanted) {
                    return false;
                }
            }
        }
        self.check(found, expected, e.span, ctx)
    }

    /// `check` for a definition with a type declared on its own.
    pub(super) fn check_declared(&mut self, clauses: &[(&Item, &Def)], found: &Ty, expected: &Ty, declared: Span) {
        let (item, def) = clauses[0];
        if !def.is_function() && matches!(unwrap_parens(&def.body).kind, ExprKind::Module { .. }) {
            self.check_value(&def.body, found, expected, Ctx::Declaration(declared));
            return;
        }
        self.check(found, expected, def_name_span(def).unwrap_or(item.span), Ctx::Declaration(declared));
    }

    /// The one written module type that a value of type `t` has to have.
    fn declared_module(&self, t: &Ty, seen: &mut Vec<VarId>) -> Option<Ty> {
        if let Some(u) = self.s.unfold(t) {
            return self.declared_module(&u, seen);
        }
        match &t.kind {
            _ if record(t).is_some_and(|r| r.declared) => Some(t.clone()),
            TyKind::Var(v) if !seen.contains(v) => {
                seen.push(*v);
                self.s.vars[v.0 as usize].upper.iter().find_map(|u| self.declared_module(u, seen))
            }
            _ => None,
        }
    }

    /// Checks the types that a literal declares, and returns the signature with them.
    fn check_types(&mut self, e: &Expr, members: &[ModuleMember], found: &Record, wanted: &Ty) -> Option<Record> {
        let types = &record(wanted)?.types;
        let place = |name: &str| {
            let of = |m: &ModuleMember| match m {
                ModuleMember::Type { name: id, private, .. } if id.name == name => Some((id.span, *private)),
                _ => None,
            };
            members.iter().find_map(of)
        };
        let missing: Vec<&TypeMember> = types.iter().filter(|t| found.get_type(&t.name).is_none()).collect();
        if let Some(first) = missing.first() {
            let names: Vec<String> = missing.iter().map(|m| format!("`{}`", m.name)).collect();
            let list = listed(&names);
            let what = if names.len() == 1 { "type" } else { "types" };
            let mut d = Diagnostic::error("$missingField", format!("this module lacks the {what} {list}"), e.span)
                .with_label(format!("missing {list}"))
                .with_secondary(first.prov, format!("`{}` is declared here", first.name));
            match missing.iter().find_map(|m| place(&m.name)) {
                Some((span, true)) => d = d.with_secondary(span, "this is `@private`, so it isn't in the module"),
                _ => d = d.with_help(format!("say which type it is, as in `{} :: …`", first.name)),
            }
            self.diags.push(d);
            return None;
        }
        for want in types {
            let has = found.get_type(&want.name).expect("none is missing");
            if has.params.len() != want.params.len() {
                let (takes, gives) = (want.params.len(), has.params.len());
                let plural = |n: usize| if n == 1 { "1 argument".to_string() } else { format!("{n} arguments") };
                self.diags.push(
                    Diagnostic::error(
                        "$arityMismatch",
                        format!("the type `{}` takes {} here, and {} in the signature", want.name, plural(gives), plural(takes)),
                        place(&want.name).map_or(e.span, |(s, _)| s),
                    )
                    .with_label(format!("takes {}", plural(gives)))
                    .with_secondary(want.prov, format!("declared with {} here", plural(takes))),
                );
                return None;
            }
        }
        let filled = self.s.instantiate_hidden(wanted, found).ok()?;
        let filled = record(&filled)?.clone();
        for want in &filled.types {
            let has = found.get_type(&want.name).expect("none is missing").clone();
            if self.s.constrain_equal(&has, want).is_err() {
                let (x, y) = (self.s.display(&has.ty, true), self.s.display(&want.ty, true));
                self.diags.push(
                    Diagnostic::error("$typeMismatch", format!("the type `{}` is `{x}`, not `{y}`", want.name), place(&want.name).map_or(e.span, |(s, _)| s))
                        .with_label(format!("`{}` is `{x}` in this module", want.name))
                        .with_secondary(want.prov, format!("the signature says that it is `{y}`")),
                );
                return None;
            }
        }
        Some(filled)
    }

    fn check_members(&mut self, e: &Expr, members: &[ModuleMember], found: &Record, wanted: &Record) -> bool {
        let missing: Vec<&Field> = wanted.fields.iter().filter(|f| !f.optional && found.get(&f.name).is_none()).collect();
        if let Some(first) = missing.first() {
            let private = private_names(members);
            let names: Vec<String> = missing.iter().map(|f| format!("`{}`", f.name)).collect();
            let (what, list) = (if names.len() == 1 { "field" } else { "fields" }, listed(&names));
            let mut d = Diagnostic::error("$missingField", format!("this module lacks the {what} {list}"), e.span)
                .with_label(format!("missing {list}"))
                .with_secondary(first.ty.prov, format!("`{}` is declared here", first.name));
            if let Some(span) = missing.iter().find_map(|f| private.get(&*f.name)) {
                d = d.with_secondary(*span, "this is `@private`, so it isn't a field");
            }
            self.diags.push(d);
            return false;
        }
        let mut ok = true;
        for want in &wanted.fields {
            let (Some(has), Some(span)) = (found.get(&want.name), member_span(members, &want.name)) else { continue };
            if !has.optional {
                ok &= self.check(&has.ty, &want.ty, span, Ctx::Field(&want.name));
            }
        }
        ok
    }
}

/// The names that a definition gives a value.
fn defined_names(item: &Item) -> Vec<String> {
    match &item.kind {
        ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) => vec![id.name.clone()],
        ItemKind::Def(Def { lhs: DefLhs::Pat(p), .. }) => bound_names(p),
        _ => Vec::new(),
    }
}

/// `a`, `a and b`, `a, b and c`.
fn listed(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [most @ .., last] => format!("{} and {last}", most.join(", ")),
    }
}

/// The members marked `@private`, and where they are defined.
fn private_names(members: &[ModuleMember]) -> HashMap<String, Span> {
    let mut names = HashMap::default();
    for m in members {
        let ModuleMember::Item(item) = m else { continue };
        if !item.attrs.iter().any(|a| a.is("private")) {
            continue;
        }
        let ids = match &item.kind {
            ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) => vec![id.clone()],
            ItemKind::Def(Def { lhs: DefLhs::Pat(p), .. }) => bound_idents(p),
            _ => continue,
        };
        for id in ids {
            names.entry(id.name).or_insert(id.span);
        }
    }
    names
}

pub(super) fn unwrap_parens(mut e: &Expr) -> &Expr {
    while let ExprKind::Paren(inner) = &e.kind {
        e = inner;
    }
    e
}

/// `{ =cfg.port }` as the definition of `port` it stands for.
fn pun_item(m: &ModuleMember) -> Option<Item> {
    let ModuleMember::Pun { name, path, span } = m else { return None };
    let def = Def {
        lhs: DefLhs::Name(name.clone()),
        implicits: Vec::new(),
        params: Vec::new(),
        ret: None,
        op: DefOp::Infer,
        op_span: *span,
        body: pun_expr(path),
    };
    Some(Item { attrs: Vec::new(), kind: ItemKind::Def(def), span: *span })
}

/// Where to report a problem with a member: its value, or its name if it is a function.
fn member_span(members: &[ModuleMember], name: &str) -> Option<Span> {
    members.iter().find_map(|m| match m {
        ModuleMember::Item(Item { kind: ItemKind::Def(def), .. }) => match &def.lhs {
            DefLhs::Name(id) if id.name == name => Some(if def.is_function() { id.span } else { def.body.span }),
            DefLhs::Pat(p) => bound_idents(p).into_iter().find(|id| id.name == name).map(|id| id.span),
            _ => None,
        },
        ModuleMember::Pun { name: id, .. } if id.name == name => Some(id.span),
        _ => None,
    })
}

/// The type variables that a written type mentions.
fn type_vars<'a>(te: &'a TypeExpr, out: &mut Vec<&'a str>) {
    match &te.kind {
        TypeKind::Var { name, args } => {
            if !out.contains(&name.as_str()) {
                out.push(name);
            }
            args.iter().for_each(|a| type_vars(a, out));
        }
        TypeKind::Named { args: xs, .. } | TypeKind::Tuple(xs) | TypeKind::Union(xs) | TypeKind::Inter(xs) => {
            xs.iter().for_each(|x| type_vars(x, out));
        }
        TypeKind::Fn { params, ret, .. } => {
            params.iter().for_each(|x| type_vars(x, out));
            type_vars(ret, out);
        }
        TypeKind::Diff(a, b) => {
            type_vars(a, out);
            type_vars(b, out);
        }
        // Each member of a signature has type variables of its own.
        _ => {}
    }
}

/// Whether a pattern is made of modules, and of what matches anything around them. It then has
/// to match every value of its type, or something is wrong with a field.
pub(super) fn is_structural(p: &Pat) -> bool {
    fn plain(p: &Pat) -> bool {
        match &p.kind {
            PatKind::Wild | PatKind::Bind(_) | PatKind::Module(_) => true,
            PatKind::Typed { pat, .. } | PatKind::As { pat, .. } => plain(pat),
            PatKind::Tuple(ps) => ps.iter().all(plain),
            _ => false,
        }
    }
    plain(p) && has_module(p, &|_| true)
}

/// Whether a field's type is only known statically, so the pattern doesn't test it.
pub(super) fn has_inferred_default(p: &Pat) -> bool {
    has_module(p, &|fields| fields.iter().any(|f| f.ty.is_none() && f.default.is_some()))
}

fn has_module(p: &Pat, which: &dyn Fn(&[ModulePatField]) -> bool) -> bool {
    match &p.kind {
        PatKind::Module(fields) => which(fields),
        PatKind::Typed { pat, .. } | PatKind::As { pat, .. } => has_module(pat, which),
        PatKind::Ctor { args: ps, .. } | PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter().any(|p| has_module(p, which)),
        PatKind::List { items, rest } => items.iter().chain(rest.as_deref()).any(|p| has_module(p, which)),
        _ => false,
    }
}

/// The field `name` of a pattern whose type was made at `prov`.
fn pattern_field<'p>(p: &'p Pat, name: &str, prov: Option<Span>) -> Option<&'p ModulePatField> {
    match &p.kind {
        PatKind::Module(fields) => fields.iter().find(|f| {
            *f.name.name == *name && (prov == Some(f.name.span) || prov == f.ty.as_ref().map(|te| te.span))
        }),
        PatKind::Typed { pat, .. } | PatKind::As { pat, .. } => pattern_field(pat, name, prov),
        PatKind::Tuple(ps) => ps.iter().find_map(|p| pattern_field(p, name, prov)),
        _ => None,
    }
}
