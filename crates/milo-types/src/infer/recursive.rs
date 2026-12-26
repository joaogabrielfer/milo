//! `::` types that contain themselves, like `Tree :: { value: Int; kids: List Tree }`. They
//! keep their name (`TyKind::Sum` with a `body`) and are looked into when needed, while other
//! `::` types are replaced by what they stand for. See DESIGN.md, "Recursive types".

use super::*;

/// The types directly inside a type expression.
pub(super) fn type_parts(te: &TypeExpr) -> Vec<&TypeExpr> {
    match &te.kind {
        TypeKind::Named { args, .. } | TypeKind::Var { args, .. } => args.iter().collect(),
        TypeKind::Tuple(xs) | TypeKind::Union(xs) | TypeKind::Inter(xs) => xs.iter().collect(),
        TypeKind::Diff(a, b) => vec![a, b],
        TypeKind::Fn { params, ret, .. } => params.iter().chain([&**ret]).collect(),
        TypeKind::Sig(members) => members.iter().map(member_type).collect(),
        TypeKind::Atom(_)
        | TypeKind::IntLit(_)
        | TypeKind::FloatLit(_)
        | TypeKind::StringLit(_)
        | TypeKind::Unit
        | TypeKind::Error => Vec::new(),
    }
}

/// The name in `Tree` or `Tree Int`.
fn named(te: &TypeExpr) -> Option<(&Ident, &[TypeExpr])> {
    match &te.kind {
        TypeKind::Named { path, args } if path.len() == 1 => Some((&path[0], args)),
        _ => None,
    }
}

fn mentions(te: &TypeExpr, params: &[String]) -> bool {
    named(te).is_some_and(|(id, args)| args.is_empty() && params.contains(&id.name))
        || scoped_parts(te, params).into_iter().any(|(x, params)| mentions(x, &params))
}

/// The types directly inside `te`, each with what is left of `names`: the types of a signature
/// and the parameters of its members hide others with the same names.
fn scoped_parts<'a>(te: &'a TypeExpr, names: &[String]) -> Vec<(&'a TypeExpr, Vec<String>)> {
    let TypeKind::Sig(members) = &te.kind else {
        return type_parts(te).into_iter().map(|x| (x, names.to_vec())).collect();
    };
    let own = own_names(members);
    let left = |hidden: &[String]| names.iter().filter(|n| !own.contains(n) && !hidden.contains(n)).cloned().collect();
    members.iter().map(|m| (member_type(m), left(&param_names(m)))).collect()
}

fn own_names(members: &[SigMember]) -> Vec<String> {
    let name = |m: &SigMember| match &m.kind {
        SigMemberKind::Value { name, .. } | SigMemberKind::TypeMember { name, .. } => name.name.clone(),
    };
    members.iter().map(name).collect()
}

fn member_type(m: &SigMember) -> &TypeExpr {
    match &m.kind {
        SigMemberKind::Value { ty, .. } | SigMemberKind::TypeMember { ty, .. } => ty,
    }
}

/// `T` in `Queue T :: List T`.
fn param_names(m: &SigMember) -> Vec<String> {
    match &m.kind {
        SigMemberKind::Value { .. } => Vec::new(),
        SigMemberKind::TypeMember { params, .. } => params.iter().map(|p| p.name.name.clone()).collect(),
    }
}

impl Checker {
    /// Registers the names of the recursive `::` types, in an order where each comes after
    /// the ones it needs to be read. Their right sides are read later, by `read_recursive`.
    pub(super) fn find_recursive(&mut self, items: &[Item]) -> Vec<String> {
        let mut names: Vec<String> = Vec::new();
        for item in items {
            if let ItemKind::TypeDef { name, .. } = &item.kind {
                if !names.contains(&name.name) && !self.s.sums.contains_key(&*name.name) {
                    names.push(name.name.clone());
                }
            }
        }
        let number = |n: &str| names.iter().position(|m| m == n);

        // Types that are nothing but themselves (`T :: T | Int`) have no meaning.
        for name in &names {
            let mut path = Vec::new();
            if self.bare_path(name, name, &mut path) {
                self.report_cyclic(name, &path);
                self.forget(name);
            }
        }
        let deps: Vec<Vec<usize>> = names
            .iter()
            .map(|n| {
                let mut out = Vec::new();
                let (params, body) = &self.aliases[n];
                self.each_alias(body, params, &mut |id, _| out.extend(number(&id.name)));
                out
            })
            .collect();
        // A type with a parameter that takes types is always replaced by its right side, so one
        // that comes back to itself through such types only would never end.
        let takes_types = |i: usize| self.alias_kinds.contains_key(&names[i]);
        let expanded: Vec<Vec<usize>> = deps
            .iter()
            .enumerate()
            .map(|(i, ds)| ds.iter().copied().filter(|d| takes_types(i) && takes_types(*d)).collect())
            .collect();
        let endless: Vec<usize> = strongly_connected(&expanded)
            .into_iter()
            .filter(|g| g.len() > 1 || expanded[g[0]].contains(&g[0]))
            .flatten()
            .collect();
        for &i in &endless {
            self.report_endless(&names[i]);
            self.forget(&names[i]);
        }
        let mut recursive: Vec<String> = Vec::new();
        for group in strongly_connected(&deps) {
            let group: Vec<usize> = group.into_iter().filter(|i| !endless.contains(i)).collect();
            if group.is_empty() {
                continue;
            }
            if group.len() == 1 && !deps[group[0]].contains(&group[0]) {
                continue;
            }
            let group: Vec<String> = group.into_iter().map(|i| names[i].clone()).collect();
            for n in &group {
                if self.reject_growing(n, &group) {
                    self.forget(n);
                } else if !self.alias_kinds.contains_key(n) {
                    // The others are replaced by their right side, which reaches a name in here.
                    recursive.push(n.clone());
                }
            }
        }
        for n in &recursive {
            let info = SumInfo {
                name: Rc::from(n.as_str()),
                n_params: self.aliases[n].0.len() as u32,
                variants: Vec::new(),
                body: Some(unknown()),
                variance: Vec::new(),
            };
            self.s.sums.insert(info.name.clone(), info);
        }
        let bare: Vec<Vec<usize>> = recursive
            .iter()
            .map(|n| {
                let mut found = Vec::new();
                self.bare(&self.aliases[n].1, &self.aliases[n].0, &mut Vec::new(), &mut found);
                found.iter().filter_map(|(m, _)| recursive.iter().position(|r| r == m)).collect()
            })
            .collect();
        strongly_connected(&bare).into_iter().flatten().map(|i| recursive[i].clone()).collect()
    }

    pub(super) fn read_recursive(&mut self, names: &[String]) {
        for name in names {
            let (params, body) = self.aliases[name].clone();
            let mut cx = TvCtx::template(params.clone());
            cx.named = true;
            cx.bound = params.iter().enumerate().map(|(i, p)| (p.clone(), mk(TyKind::Param(i as u32), DUMMY))).collect();
            let t = self.ty_of(&body, &mut cx);
            self.s.sums.get_mut(name.as_str()).expect("registered before").body = Some(t);
        }
    }

    /// Whether a recursive type has literal types in it (`{ kind: "leaf" }`).
    pub(super) fn has_literals(&self, name: &str) -> bool {
        fn go(c: &Checker, te: &TypeExpr, seen: &mut Vec<String>) -> bool {
            if matches!(te.kind, TypeKind::IntLit(_) | TypeKind::FloatLit(_) | TypeKind::StringLit(_)) {
                return true;
            }
            if let Some((id, _)) = named(te) {
                if let (Some((_, body)), false) = (c.aliases.get(&id.name), seen.contains(&id.name)) {
                    seen.push(id.name.clone());
                    if go(c, body, seen) {
                        return true;
                    }
                }
            }
            type_parts(te).into_iter().any(|x| go(c, x, seen))
        }
        self.aliases.get(name).is_some_and(|(_, body)| go(self, body, &mut vec![name.to_string()]))
    }

    /// Makes a type that was reported mean `?`, so nothing else is said about it.
    fn forget(&mut self, name: &str) {
        let (_, body) = self.aliases.get_mut(name).expect("only names of types are forgotten");
        body.kind = TypeKind::Error;
    }

    fn each_alias<'a>(&self, te: &'a TypeExpr, params: &[String], f: &mut dyn FnMut(&'a Ident, &'a [TypeExpr])) {
        if let Some((id, args)) = named(te) {
            if self.aliases.contains_key(&id.name) && !params.contains(&id.name) {
                f(id, args);
            }
        }
        // The types of a signature hide others with the same names.
        let TypeKind::Sig(members) = &te.kind else {
            return type_parts(te).into_iter().for_each(|x| self.each_alias(x, params, f));
        };
        let own = own_names(members);
        for m in members {
            let inner = [params, &own, &param_names(m)].concat();
            self.each_alias(member_type(m), &inner, f);
        }
    }

    /// The names that `te` is made of directly: not inside a module, constructor, tuple or
    /// function. `Tree | None` is made of `Tree`, and `List Tree` isn't.
    fn bare<'a>(&'a self, te: &'a TypeExpr, params: &[String], seen: &mut Vec<String>, out: &mut Vec<(String, Span)>) {
        match &te.kind {
            TypeKind::Union(xs) | TypeKind::Inter(xs) => xs.iter().for_each(|x| self.bare(x, params, seen, out)),
            TypeKind::Diff(a, b) => [a, b].into_iter().for_each(|x| self.bare(x, params, seen, out)),
            _ => {
                let Some((id, args)) = named(te) else { return };
                let name = &id.name;
                if params.contains(name) {
                    return out.push((name.clone(), id.span));
                }
                let Some((theirs, body)) = self.aliases.get(name) else {
                    if matches!(name.as_str(), "Nullable" | "Fallible" | "Pure") {
                        args.iter().take(1).for_each(|a| self.bare(a, params, seen, out));
                    }
                    return;
                };
                out.push((name.clone(), id.span));
                // `Id T :: T` is made of its argument.
                if seen.contains(name) {
                    return;
                }
                seen.push(name.clone());
                let mut inside = Vec::new();
                self.bare(body, theirs, seen, &mut inside);
                seen.pop();
                for (p, a) in theirs.iter().zip(args) {
                    if inside.iter().any(|(n, _)| n == p) {
                        self.bare(a, params, seen, out);
                    }
                }
            }
        }
    }

    /// Finds how `from` is made of `to`, through other types.
    fn bare_path(&self, from: &str, to: &str, path: &mut Vec<(String, Span)>) -> bool {
        let Some((params, body)) = self.aliases.get(from) else { return false };
        let mut next = Vec::new();
        self.bare(body, params, &mut Vec::new(), &mut next);
        for (name, span) in next {
            if path.iter().any(|(n, _)| *n == name) || params.contains(&name) {
                continue;
            }
            path.push((name.clone(), span));
            if name == to || self.bare_path(&name, to, path) {
                return true;
            }
            path.pop();
        }
        false
    }

    fn report_cyclic(&mut self, name: &str, path: &[(String, Span)]) {
        let mut from = name;
        let mut d = Diagnostic::error("$cyclicType", format!("the type `{name}` is defined as itself"), path[0].1);
        for (i, (to, span)) in path.iter().enumerate() {
            let label = if to == from { format!("`{to}` again") } else { format!("`{from}` is made of `{to}`") };
            d = if i == 0 { d.with_label(label) } else { d.with_secondary(*span, label) };
            from = to;
        }
        self.diags.push(
            d.with_note("a type can contain itself inside a module, a constructor, a tuple or a function type")
                .with_help(format!("put it inside something, as in `List {name}` or `{{ next: {name} | None }}`")),
        );
    }

    /// Reports `Node (P: Type -> Type) :: { next: P (Node P) }`.
    fn report_endless(&mut self, name: &str) {
        let (params, body) = &self.aliases[name];
        let mut inner: Option<(String, Span)> = None;
        self.each_alias(body, params, &mut |id, _| {
            if self.alias_kinds.contains_key(&id.name) {
                inner.get_or_insert((id.name.clone(), id.span));
            }
        });
        let Some((inner, span)) = inner else { return };
        let p = self.alias_kinds[name].iter().position(|n| *n > 0).map_or("F", |i| params[i].as_str());
        let label = if inner == name { format!("`{name}` again") } else { format!("`{inner}` contains `{name}`") };
        self.diags.push(
            Diagnostic::error("$unsupportedKind", "a type with a parameter that takes types can't contain itself yet", span)
                .with_label(label)
                .with_help(format!("take the whole type instead: `{p}` for `{p} ({inner} {p})`")),
        );
    }

    /// Reports `T A :: { next: T (List A) }`: each step inside has a bigger argument, so
    /// comparing two of these would never end.
    fn reject_growing(&mut self, name: &str, group: &[String]) -> bool {
        let (params, body) = &self.aliases[name];
        let mut bad: Option<(String, Span)> = None;
        self.each_alias(body, params, &mut |id, args| {
            let grows = |a: &&TypeExpr| mentions(a, params) && !matches!(named(a), Some((p, [])) if params.contains(&p.name));
            if let (true, Some(a)) = (group.contains(&id.name), args.iter().find(grows)) {
                bad.get_or_insert((id.name.clone(), a.span));
            }
        });
        let Some((inner, span)) = bad else { return false };
        self.diags.push(
            Diagnostic::error("$growingType", format!("`{name}` contains `{inner}` with an argument that keeps growing"), span)
                .with_label("bigger at each step inside")
                .with_note("the types inside a recursive type have to repeat, or comparing it would never end")
                .with_help(format!("pass the parameters on as they are, or declare `{name}` with `::=`, which is compared by name")),
        );
        true
    }
}
