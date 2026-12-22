//! Modules and signatures (M4; see DESIGN.md, "Modules").

use super::*;
use crate::FieldFact;
use milo_syntax::pun_expr;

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

impl Checker {
    // ---- Signatures ----------------------------------------------------------------------

    pub(super) fn sig_type(&mut self, members: &[SigMember], cx: &mut TvCtx, sp: Span) -> Ty {
        let mut fields: Vec<Field> = Vec::new();
        let mut first: HashMap<&str, Span> = HashMap::new();
        for m in members {
            let SigMemberKind::Value { name, optional, ty } = &m.kind else {
                // Type members come with slice 4.3.
                return unknown();
            };
            let ty = self.member_type(ty, cx);
            if let Some(before) = first.insert(&name.name, name.span) {
                self.duplicate_field(name, before);
                continue;
            }
            fields.push(Field { name: Rc::from(name.name.as_str()), optional: *optional, ty });
        }
        mk(TyKind::Module(Record { fields, exact: false, declared: true }), sp)
    }

    fn duplicate_field(&mut self, name: &Ident, before: Span) {
        // An alias is read once for each use.
        if self.diags.iter().any(|d| d.span == name.span && d.code == "$duplicateDefinition") {
            return;
        }
        self.diags.push(
            Diagnostic::error("$duplicateDefinition", format!("the field `{}` is declared twice", name.name), name.span)
                .with_label("declared again here")
                .with_secondary(before, "first declared here"),
        );
    }

    /// The type of a signature member. In a named signature the type variables belong to the
    /// member: `map` in `Functor` works for any `'A`, whoever has the module.
    fn member_type(&mut self, te: &TypeExpr, cx: &mut TvCtx) -> Ty {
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
        let mut merged: Option<Record> = None;
        let mut rest = Vec::new();
        for x in members {
            // A signature that contains itself is one all the same.
            let x = self.s.unfold(&x).unwrap_or(x);
            match &x.kind {
                TyKind::Module(r) => {
                    merged = Some(match merged {
                        Some(m) => self.intersect_records(&m, r),
                        None => r.clone(),
                    });
                }
                TyKind::Unknown => return unknown(),
                _ => rest.push(x),
            }
        }
        let module = mk(TyKind::Module(merged.expect("one is a signature")), sp);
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

    fn intersect_records(&mut self, a: &Record, b: &Record) -> Record {
        let mut merged = merge_records(a, b);
        for f in &mut merged.fields {
            let (Some(x), Some(y)) = (a.get(&f.name), b.get(&f.name)) else { continue };
            f.ty = match (&x.ty.kind, &y.ty.kind) {
                (TyKind::Module(p), TyKind::Module(q)) => mk(TyKind::Module(self.intersect_records(p, q)), x.ty.prov),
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
        let puns: Vec<Option<Item>> = members.iter().map(pun_item).collect();
        let mut groups: Vec<Group<'_>> = Vec::new();
        let mut decls: HashMap<&str, &TypeExpr> = HashMap::new();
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
                ItemKind::Def(def) => {
                    let DefLhs::Name(id) = &def.lhs else { continue };
                    match groups.last_mut() {
                        Some(g) if g.id.name == id.name && !def.params.is_empty() => g.clauses.push((item, def)),
                        _ => groups.push(Group { id, clauses: vec![(item, def)], declared: None }),
                    }
                }
                _ => {}
            }
        }
        let index: HashMap<&str, usize> = groups.iter().enumerate().map(|(i, g)| (g.id.name.as_str(), i)).collect();
        let deps: Vec<Vec<usize>> = groups
            .iter()
            .enumerate()
            .map(|(i, g)| {
                let reads = g.clauses.iter().flat_map(|(_, d)| free_names_of_def(d));
                // A value's own name is the outer one.
                reads.filter_map(|(n, _)| index.get(n.as_str()).copied()).filter(|d| *d != i).collect()
            })
            .collect();
        for g in &mut groups {
            g.declared = decls.get(g.id.name.as_str()).copied();
            // What the others are defined with depends on what the literal is for.
            if g.declared.is_some() || g.clauses.iter().any(|(_, d)| d.ret.is_some()) {
                self.check_ops(&g.clauses, g.declared.map(|te| te.span));
            }
        }

        self.push();
        let mut own: HashMap<String, Ty> = HashMap::new();
        for scc in strongly_connected(&deps) {
            let together: Vec<Group<'_>> =
                scc.iter().map(|i| Group { clauses: groups[*i].clauses.clone(), ..groups[*i] }).collect();
            let types = self.infer_local_groups(&together);
            own.extend(together.iter().map(|g| g.id.name.clone()).zip(types));
        }
        let mut spreads = Vec::new();
        for m in members {
            if let ModuleMember::Spread(e, _) = m {
                let t = self.infer(e);
                spreads.push((e.span, self.spread_fields(e, &t)));
            }
        }
        self.pop();
        if spreads.iter().any(|(_, fields)| fields.is_none()) {
            return unknown();
        }
        self.reject_ambiguous(&spreads, &own);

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
            own.remove(*name);
        }
        let mine = |name: &str| own.get(name).map(|ty| Field { name: Rc::from(name), optional: false, ty: ty.clone() });
        let mut next = 0;
        for (m, pun) in members.iter().zip(&puns) {
            match (m, pun) {
                (ModuleMember::Spread(..), _) => {
                    for f in spreads[next].1.iter().flatten() {
                        match mine(&f.name) {
                            Some(own) => add(own, None),
                            None => add(f.clone(), Some(next)),
                        }
                    }
                    next += 1;
                }
                (_, Some(item)) | (ModuleMember::Item(item), _) => {
                    if let ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) = &item.kind {
                        mine(&id.name).into_iter().for_each(|f| add(f, None));
                    }
                }
                _ => {}
            }
        }
        if !spreads.is_empty() {
            self.facts.modules.insert(sp, facts);
        }
        mk(TyKind::Module(Record { fields, exact: true, declared: false }), sp)
    }

    /// The fields that `{ ..e }` copies: the ones its type shows. `None` if its type isn't
    /// known.
    fn spread_fields(&mut self, e: &Expr, whole: &Ty) -> Option<Vec<Field>> {
        let sources = self.s.sources(whole);
        let mut common: Option<Vec<Field>> = None;
        for t in &sources {
            let open = self.s.unfold(t);
            let fields = match &open.as_ref().unwrap_or(t).kind {
                TyKind::Module(r) => r.fields.clone(),
                TyKind::Void => continue,
                TyKind::Inter(xs) if xs.iter().any(|x| matches!(x.kind, TyKind::Module(_))) => {
                    let of = |x: &Ty| if let TyKind::Module(r) = &x.kind { r.fields.clone() } else { Vec::new() };
                    xs.iter().flat_map(of).collect()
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
                None => fields,
                Some(before) => before
                    .into_iter()
                    .filter_map(|f| {
                        let g = fields.iter().find(|g| g.name == f.name)?;
                        let ty = if Rc::ptr_eq(&f.ty, &g.ty) {
                            f.ty.clone()
                        } else {
                            mk(TyKind::Union(vec![f.ty.clone(), g.ty.clone()]), f.ty.prov)
                        };
                        Some(Field { optional: f.optional || g.optional, ty, ..f })
                    })
                    .collect(),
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

    fn reject_ambiguous(&mut self, spreads: &[(Span, Option<Vec<Field>>)], own: &HashMap<String, Ty>) {
        let mut from: HashMap<Rc<str>, Span> = HashMap::new();
        for (span, fields) in spreads {
            for f in fields.iter().flatten().filter(|f| !own.contains_key(&*f.name)) {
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

    pub(super) fn infer_field(&mut self, target: &Expr, field: &Ident) -> Ty {
        let t = self.infer(target);
        if let TyKind::Module(r) = &self.s.unfold(&t).as_ref().unwrap_or(&t).kind {
            if let Some(f) = r.get(&field.name).filter(|f| !f.optional) {
                let ty = self.s.open(&f.ty);
                self.note(field.span, &ty);
                return ty;
            }
        }
        let result = self.fresh(field.span);
        let wanted = Field { name: Rc::from(field.name.as_str()), optional: false, ty: result.clone() };
        let wanted = mk(TyKind::Module(Record { fields: vec![wanted], exact: false, declared: false }), field.span);
        self.note(field.span, &result);
        match self.s.constrain(&t, &wanted) {
            Ok(()) => result,
            Err(m) => {
                let d = match &m.kind {
                    MismatchKind::Types | MismatchKind::Arity { .. } => {
                        let (whole, part) = (self.s.display(&t, true), self.s.display(&m.found, true));
                        let mut d = Diagnostic::error("$notAModule", format!("`{part}` has no fields"), field.span)
                            .with_label(format!("`{}` is a field to read from a module", field.name))
                            .with_secondary(target.span, format!("this is `{whole}`"));
                        if is_failure(&m.found) {
                            d = d.with_help("unwrap it first: `?` passes the failure on, and `?? default` replaces it");
                        }
                        d
                    }
                    _ => self.field_problem(&t, &m, field.span),
                };
                self.diags.push(d);
                unknown()
            }
        }
    }

    /// The diagnostic for a module that lacks a field, or may lack it.
    pub(super) fn field_problem(&mut self, whole: &Ty, m: &Mismatch, span: Span) -> Diagnostic {
        let (outer, found) = (self.s.display(whole, true), self.s.display(&m.found, true));
        let (has, wants) = (self.s.unfold(&m.found), self.s.unfold(&m.expected));
        let (has, wants) = (has.as_ref().unwrap_or(&m.found), wants.as_ref().unwrap_or(&m.expected));
        let names: Vec<String> = match &has.kind {
            TyKind::Module(r) => r.fields.iter().map(|f| f.name.to_string()).collect(),
            _ => Vec::new(),
        };
        // Where the field is asked for: a `.name`, or a written type.
        let wanted = match &wants.kind {
            TyKind::Module(r) => Some(r),
            _ => None,
        };
        let needed = |name: &str| {
            let declared = wanted.filter(|r| r.declared).and_then(|r| r.get(name)).map(|f| f.ty.prov);
            declared.unwrap_or(m.expected.prov)
        };
        let at = |name: &str| m.path.iter().map(|p| &**p).chain([name]).collect::<Vec<_>>().join(".");
        let mut d = match &m.kind {
            MismatchKind::OptionalField(name) => {
                let mut d = Diagnostic::error("$optionalField", format!("the field `{}` may be absent", at(name)), span);
                d = if needed(name) == span {
                    d.with_label(format!("`{name}` is optional in this module"))
                } else {
                    d.with_label(format!("`{name}` is optional in `{found}`")).with_secondary(needed(name), "it is needed here")
                };
                if let TyKind::Module(r) = &has.kind {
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
            MismatchKind::Types | MismatchKind::Arity { .. } => unreachable!("not about a field"),
        };
        if outer != found {
            d = d.with_note(format!("the whole type is `{outer}`"));
        }
        d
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
            TyKind::Module(r) if r.declared => {
                sig.declared = true;
                sig.fields.extend(r.fields.iter().cloned());
            }
            TyKind::Module(r) => sig.used.extend(r.fields.iter().map(|f| f.name.clone())),
            TyKind::Union(xs) | TyKind::Inter(xs) => xs.iter().for_each(|x| self.collect_signature(x, seen, sig)),
            TyKind::Var(v) if !seen.contains(v) => {
                seen.push(*v);
                self.s.vars[v.0 as usize].upper.iter().for_each(|u| self.collect_signature(u, seen, sig));
            }
            TyKind::Forall(_, b) | TyKind::When(b, _) | TyKind::Filter(b, _) => self.collect_signature(b, seen, sig),
            TyKind::Unknown => sig.unknown = true,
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
                ModuleMember::Pun(path, _) => (path.last().expect("a pun has a name"), None),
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
                DefLhs::Op(..) => continue,
            };
            let ty = declared.or(def.ret.as_ref().or(first.ret.as_ref()).map(|(_, te)| te.span));
            match (def.op, ty) {
                (DefOp::Check, None) => self.undeclared(&what, def.op_span),
                (DefOp::Infer, Some(ty)) => self.diags.push(
                    Diagnostic::error(
                        "$wrongDefinitionOperator",
                        format!("{what} has a declared type, so it is defined with `=`"),
                        def.op_span,
                    )
                    .with_label("this infers a new type")
                    .with_secondary(ty, "its type is declared here")
                    .with_suggestion(def.op_span, "=", "check it against the declared type"),
                ),
                _ => {}
            }
        }
    }

    // ---- Checking a literal ---------------------------------------------------------------

    /// `check` for the value of `e`. Problems with a module literal are reported at its
    /// members.
    pub(super) fn check_value(&mut self, e: &Expr, found: &Ty, expected: &Ty, ctx: Ctx<'_>) -> bool {
        if let (ExprKind::Module { members }, TyKind::Module(r)) = (&unwrap_parens(e).kind, &found.kind) {
            if let Some(wanted) = self.declared_module(expected, &mut Vec::new()) {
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
        if def.params.is_empty() && matches!(unwrap_parens(&def.body).kind, ExprKind::Module { .. }) {
            self.check_value(&def.body, found, expected, Ctx::Declaration(declared));
            return;
        }
        self.check(found, expected, def_name_span(def).unwrap_or(item.span), Ctx::Declaration(declared));
    }

    /// The one written module type that a value of type `t` has to have.
    fn declared_module(&self, t: &Ty, seen: &mut Vec<VarId>) -> Option<Record> {
        if let Some(u) = self.s.unfold(t) {
            return self.declared_module(&u, seen);
        }
        match &t.kind {
            TyKind::Module(r) if r.declared => Some(r.clone()),
            TyKind::Var(v) if !seen.contains(v) => {
                seen.push(*v);
                self.s.vars[v.0 as usize].upper.iter().find_map(|u| self.declared_module(u, seen))
            }
            TyKind::When(b, _) => self.declared_module(b, seen),
            _ => None,
        }
    }

    fn check_members(&mut self, e: &Expr, members: &[ModuleMember], found: &Record, wanted: &Record) -> bool {
        let missing: Vec<&Field> = wanted.fields.iter().filter(|f| !f.optional && found.get(&f.name).is_none()).collect();
        if let Some(first) = missing.first() {
            let private = private_names(members);
            let names: Vec<String> = missing.iter().map(|f| format!("`{}`", f.name)).collect();
            let (what, list) = match &names[..] {
                [one] => ("field", one.clone()),
                [most @ .., last] => ("fields", format!("{} and {last}", most.join(", "))),
                [] => unreachable!("one is missing"),
            };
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

/// The members marked `@private`, and where they are defined.
fn private_names(members: &[ModuleMember]) -> HashMap<&str, Span> {
    let mut names = HashMap::new();
    for m in members {
        let ModuleMember::Item(item) = m else { continue };
        if let ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) = &item.kind {
            if item.attrs.iter().any(|a| a.is("private")) {
                names.entry(id.name.as_str()).or_insert(id.span);
            }
        }
    }
    names
}

fn unwrap_parens(mut e: &Expr) -> &Expr {
    while let ExprKind::Paren(inner) = &e.kind {
        e = inner;
    }
    e
}

/// `{ =cfg.port }` as the definition of `port` it stands for.
fn pun_item(m: &ModuleMember) -> Option<Item> {
    let ModuleMember::Pun(path, span) = m else { return None };
    let name = path.last()?.clone();
    let def = Def {
        lhs: DefLhs::Name(name),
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
            DefLhs::Name(id) if id.name == name => Some(if def.params.is_empty() { def.body.span } else { id.span }),
            _ => None,
        },
        ModuleMember::Pun(path, _) => path.last().filter(|id| id.name == name).map(|id| id.span),
        _ => None,
    })
}
