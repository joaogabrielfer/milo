//! Moves the types and constructors that are declared inside modules to the top of the file.
//!
//! `geo := { Shape ::= Circle Float | Dot; … }` becomes the item `geo.Shape ::= geo.Circle Float
//! | geo.Dot`, and every `Shape` that means it is renamed. After this, one name means one type
//! everywhere, so nothing else has to know about scopes of types. The literal keeps a
//! `ModuleMember::Type` for each, since they are still its members.
//!
//! `geo.Shape` from outside is resolved here too when `geo` is plainly a module literal. Other
//! paths (`counter.Counter`, where `counter` is sealed) take the type checker.

use crate::ast::*;
use crate::diag::{closest_match, Diagnostic};
use crate::free::bound_names;
use crate::span::Span;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub struct LiftResult {
    pub file: File,
    pub diagnostics: Vec<Diagnostic>,
}

/// How a type or constructor is shown: `geo.Shape`. The compiler's own additions, which tell
/// apart two that are written the same, are left out.
pub fn shown_name(name: &str) -> &str {
    let name = name.split('~').next().unwrap_or(name);
    name.strip_prefix("module.").or_else(|| name.strip_prefix("block.")).unwrap_or(name)
}

/// Its name where it is declared: `Shape`.
pub fn declared_name(name: &str) -> &str {
    let name = shown_name(name);
    name.rsplit('.').next().unwrap_or(name)
}

/// The name (or path) that someone who wrote `wanted` may have meant.
pub fn suggest_name<'a>(wanted: &str, names: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let hidden = |n: &str| n.starts_with("module.") || n.starts_with("block.") || n.contains('~');
    let mut names: Vec<&str> = names.into_iter().filter(|n| !hidden(n)).collect();
    names.sort_unstable();
    if let Some(path) = names.iter().find(|n| n.contains('.') && declared_name(n) == wanted) {
        return Some(path);
    }
    let best = closest_match(wanted, names.iter().map(|n| declared_name(n)))?;
    // The one that needs no path first.
    names.iter().find(|n| **n == best).or_else(|| names.iter().find(|n| declared_name(n) == best)).copied()
}

pub fn lift_types(file: &File) -> LiftResult {
    let mut file = file.clone();
    let mut l = Lift::default();
    for item in &file.items {
        l.used.extend(declared(item).into_iter().map(|(id, _)| id.name.clone()));
    }
    let mut names: HashMap<String, Option<Rc<Module>>> = HashMap::new();
    for item in &file.items {
        for (name, module) in l.values_of(item, "") {
            names.insert(name, module);
        }
    }
    l.values.push(names);
    l.reject_duplicates(file.items.iter());
    for item in &mut file.items {
        l.item(item, "");
    }
    file.items.append(&mut l.lifted);
    file.hides_types = l.hides_types;
    LiftResult { file, diagnostics: l.diagnostics }
}

/// What a module literal declares, as far as its text says.
#[derive(Default)]
struct Module {
    /// Each type and constructor: its name in the whole file, and whether it is private.
    types: HashMap<String, (String, bool)>,
    modules: HashMap<String, Rc<Module>>,
}

#[derive(Default)]
struct Lift {
    lifted: Vec<Item>,
    /// Names that are taken in the whole file.
    used: HashSet<String>,
    /// What a type name means, innermost scope last. `None` is a type parameter or a member of a
    /// signature, which keeps its name.
    types: Vec<HashMap<String, Option<String>>>,
    /// The modules that values are known to be; `None` for any other value.
    values: Vec<HashMap<String, Option<Rc<Module>>>>,
    /// Inside a function (or a loop), which can run more than once.
    repeats: bool,
    /// See `File::hides_types`.
    hides_types: bool,
    diagnostics: Vec<Diagnostic>,
}

/// The types and constructors that an item declares. The flag is for constructors.
fn declared(item: &Item) -> Vec<(&Ident, bool)> {
    match &item.kind {
        ItemKind::TypeDef { name, .. } => vec![(name, false)],
        ItemKind::QuickEnum { name, variants, .. } => {
            [(name, false)].into_iter().chain(variants.iter().map(|v| (&v.name, true))).collect()
        }
        ItemKind::CtorHead(decl) => vec![(&decl.name, true)],
        _ => Vec::new(),
    }
}

fn is_private(item: &Item) -> bool {
    item.attrs.iter().any(|a| a.is("private"))
}

fn module_literal(e: &Expr) -> Option<&Vec<ModuleMember>> {
    match &e.kind {
        ExprKind::Module { members } => Some(members),
        ExprKind::Paren(inner) => module_literal(inner),
        _ => None,
    }
}

fn join(path: &str, name: &str) -> String {
    if path.is_empty() { name.to_string() } else { format!("{path}.{name}") }
}

impl Lift {
    // ---- What modules declare ------------------------------------------------------------

    /// The values an item defines, and which modules they are.
    fn values_of(&mut self, item: &Item, path: &str) -> Vec<(String, Option<Rc<Module>>)> {
        let ItemKind::Def(def) = &item.kind else { return Vec::new() };
        match &def.lhs {
            DefLhs::Name(id) => {
                // A signature decides what the outside sees of the others.
                let plain = def.params.is_empty() && def.ret.is_none();
                let module = module_literal(&def.body).filter(|_| plain);
                let module = module.map(|members| Rc::new(self.declare(members, &join(path, &id.name))));
                vec![(id.name.clone(), module)]
            }
            DefLhs::Pat(p) => bound_names(p).into_iter().map(|n| (n, None)).collect(),
            DefLhs::Op(..) => Vec::new(),
        }
    }

    /// Names everything that a literal declares, and the literals in it.
    fn declare(&mut self, members: &[ModuleMember], path: &str) -> Module {
        let mut module = Module::default();
        for m in members {
            let ModuleMember::Item(item) = m else { continue };
            self.name_types(item, path, &mut module);
            for (name, inner) in self.values_of(item, path) {
                module.modules.extend(inner.map(|m| (name, m)));
            }
        }
        module
    }

    fn name_types(&mut self, item: &Item, path: &str, module: &mut Module) {
        for (id, _) in declared(item) {
            // `Ticket ::= Ticket Int` has a type and a constructor with one name.
            if module.types.contains_key(&id.name) {
                continue;
            }
            let mut base = join(if path.is_empty() { "module" } else { path }, &id.name);
            if is_private(item) {
                base.push_str("~private");
            }
            let mut name = base.clone();
            let mut n = 2;
            while !self.used.insert(name.clone()) {
                name = format!("{base}~{n}");
                n += 1;
            }
            module.types.insert(id.name.clone(), (name, is_private(item)));
        }
    }

    /// Reports two types, or two constructors, with one name.
    fn reject_duplicates<'a>(&mut self, items: impl Iterator<Item = &'a Item>) {
        let mut seen: HashMap<&str, Span> = HashMap::new();
        for (id, ctor) in items.flat_map(declared) {
            // `milo-hir` reports constructors, with their arities.
            if ctor {
                continue;
            }
            if let Some(before) = seen.insert(&id.name, id.span) {
                self.diagnostics.push(
                    Diagnostic::error("$duplicateDefinition", format!("the type `{}` is defined twice", id.name), id.span)
                        .with_label("defined again here")
                        .with_secondary(before, "first defined here"),
                );
            }
        }
    }

    fn reject_repeated(&mut self, item: &Item) {
        if !self.repeats {
            return;
        }
        for (id, _) in declared(item).into_iter().filter(|(_, ctor)| *ctor).take(1) {
            self.diagnostics.push(
                Diagnostic::error("$localConstructor", format!("the constructor `{}` is declared inside a function", id.name), id.span)
                    .with_label("each call would make a new constructor, which isn't supported yet")
                    .with_help("declare it outside the function, at the top of the file or in a module there"),
            );
        }
    }

    // ---- Names ---------------------------------------------------------------------------

    fn rename(&self, id: &mut Ident) {
        if let Some(Some(name)) = self.types.iter().rev().find_map(|s| s.get(&id.name)) {
            id.name = name.clone();
        }
    }

    /// Resolves `geo.Shape` if the text says what it is.
    fn resolve(&self, path: &[Ident]) -> Option<String> {
        let [first, inner @ .., last] = path else { return None };
        let mut module = self.values.iter().rev().find_map(|s| s.get(&first.name))?.clone()?;
        for id in inner {
            let next = module.modules.get(&id.name)?.clone();
            module = next;
        }
        module.types.get(&last.name).filter(|(_, private)| !private).map(|(name, _)| name.clone())
    }

    fn path(&self, path: &mut Vec<Ident>) {
        if let [id] = &mut path[..] {
            return self.rename(id);
        }
        if let Some(name) = self.resolve(path) {
            let span = path[0].span.merge(path[path.len() - 1].span);
            *path = vec![Ident { name, span }];
        }
    }

    /// Names that keep their spelling in `f`.
    fn with_own_types(&mut self, names: impl Iterator<Item = String>, f: impl FnOnce(&mut Self)) {
        self.types.push(names.map(|n| (n, None)).collect());
        f(self);
        self.types.pop();
    }

    /// Runs `f` in a scope of values that aren't known modules.
    fn with_values(&mut self, names: Vec<String>, f: impl FnOnce(&mut Self)) {
        self.values.push(names.into_iter().map(|n| (n, None)).collect());
        f(self);
        self.values.pop();
    }

    fn repeated(&mut self, f: impl FnOnce(&mut Self)) {
        let before = std::mem::replace(&mut self.repeats, true);
        f(self);
        self.repeats = before;
    }

    // ---- The walk ------------------------------------------------------------------------

    fn item(&mut self, item: &mut Item, path: &str) {
        for a in &mut item.attrs {
            a.value.iter_mut().for_each(|e| self.expr(e, ""));
            a.ty.iter_mut().for_each(|t| self.ty(t));
        }
        match &mut item.kind {
            ItemKind::Use(_) => {}
            ItemKind::ModuleDef { ascription, value, .. } => {
                ascription.iter_mut().for_each(|(_, t)| self.ty(t));
                self.expr(value, path);
            }
            ItemKind::TypeDef { params, body, .. } => {
                let names: Vec<String> = params.iter().map(|p| p.name.name.clone()).collect();
                self.with_own_types(names.into_iter(), |l| l.ty(body));
            }
            ItemKind::QuickEnum { params, variants, .. } => {
                let names: Vec<String> = params.iter().map(|p| p.name.name.clone()).collect();
                self.with_own_types(names.into_iter(), |l| variants.iter_mut().for_each(|v| l.ctor(v)));
            }
            ItemKind::CtorHead(decl) => self.ctor(decl),
            ItemKind::Decl { ty, .. } => self.ty(ty),
            ItemKind::Def(def) => self.def(def, path),
            ItemKind::ImplicitDef { implicits, ty, body } => {
                self.sig(implicits);
                self.ty(ty);
                self.expr(body, path);
            }
            ItemKind::ImplicitStmt(e) => self.expr(e, path),
        }
    }

    fn ctor(&mut self, decl: &mut CtorDecl) {
        for p in &mut decl.params {
            if let CtorParam::Type(t) | CtorParam::Named { ty: t, .. } = p {
                self.ty(t);
            }
        }
    }

    fn def(&mut self, def: &mut Def, path: &str) {
        self.sig(&mut def.implicits);
        let mut names = Vec::new();
        for p in &mut def.params {
            self.pat(p);
            names.extend(bound_names(p));
        }
        if let DefLhs::Pat(p) = &mut def.lhs {
            self.pat(p);
        }
        let path = match &def.lhs {
            DefLhs::Name(id) => join(path, &id.name),
            _ => String::new(),
        };
        let is_fn = !def.params.is_empty();
        self.with_values(names, |l| {
            def.ret.iter_mut().for_each(|(_, t)| l.ty(t));
            if is_fn {
                l.repeated(|l| l.expr(&mut def.body, &path));
            } else {
                l.expr(&mut def.body, &path);
            }
        });
    }

    /// Takes the types out of a module literal, and walks the rest with them in scope.
    fn members(&mut self, members: &mut Vec<ModuleMember>, path: &str) {
        let name = path.rsplit('.').next().unwrap_or_default();
        let found = self.values.iter().rev().find_map(|s| s.get(name)).cloned().flatten();
        let module = match found {
            // The same literal: its names start with its path.
            Some(m) if self.named_for(&m, members, path) => m,
            _ => Rc::new(self.declare(members, path)),
        };
        let mut own: Vec<Item> = Vec::new();
        for m in members.iter_mut() {
            let ModuleMember::Item(item) = m else { continue };
            if declared(item).is_empty() {
                continue;
            }
            self.reject_repeated(item);
            own.push(item.clone());
        }
        self.reject_duplicates(own.iter());
        self.types.push(module.types.iter().map(|(n, (full, _))| (n.clone(), Some(full.clone()))).collect());
        let mut names: HashMap<String, Option<Rc<Module>>> = HashMap::new();
        for m in members.iter() {
            match m {
                ModuleMember::Item(Item { kind: ItemKind::Def(def), .. }) => match &def.lhs {
                    DefLhs::Name(id) => {
                        names.insert(id.name.clone(), module.modules.get(&id.name).cloned());
                    }
                    DefLhs::Pat(p) => names.extend(bound_names(p).into_iter().map(|n| (n, None))),
                    DefLhs::Op(..) => {}
                },
                ModuleMember::Pun(path, _) => {
                    names.extend(path.last().map(|id| (id.name.clone(), None)));
                }
                _ => {}
            }
        }
        self.values.push(names);
        let mut out: Vec<ModuleMember> = Vec::new();
        for m in members.drain(..) {
            match m {
                ModuleMember::Item(item) if !declared(&item).is_empty() => {
                    let private = is_private(&item);
                    for (id, ctor) in declared(&item) {
                        let global = module.types[&id.name].0.clone();
                        out.push(ModuleMember::Type { name: id.clone(), global, ctor, private });
                    }
                    self.lift(item);
                }
                ModuleMember::Item(mut item) => {
                    self.item(&mut item, path);
                    out.push(ModuleMember::Item(item));
                }
                ModuleMember::Spread(mut e, sp) => {
                    self.expr(&mut e, "");
                    out.push(ModuleMember::Spread(e, sp));
                }
                other => out.push(other),
            }
        }
        *members = out;
        self.values.pop();
        self.types.pop();
    }

    /// Whether `m` was made by `declare` for this literal.
    fn named_for(&self, m: &Module, members: &[ModuleMember], path: &str) -> bool {
        members.iter().all(|member| match member {
            ModuleMember::Item(item) => declared(item).iter().all(|(id, _)| {
                m.types.get(&id.name).is_some_and(|(full, _)| full.split('~').next() == Some(&join(path, &id.name)))
            }),
            _ => true,
        })
    }

    /// Moves a type declaration to the top of the file, under its full name.
    fn lift(&mut self, mut item: Item) {
        self.item(&mut item, "");
        match &mut item.kind {
            ItemKind::TypeDef { name, .. } => self.rename(name),
            ItemKind::QuickEnum { name, variants, .. } => {
                self.rename(name);
                variants.iter_mut().for_each(|v| self.rename(&mut v.name));
            }
            ItemKind::CtorHead(decl) => self.rename(&mut decl.name),
            _ => unreachable!("only types are lifted"),
        }
        self.lifted.push(item);
    }

    fn block(&mut self, stmts: &mut Vec<Stmt>) {
        let mut module = Module::default();
        let mut own = Vec::new();
        for s in stmts.iter() {
            let Stmt::Item(item) = s else { continue };
            if !declared(item).is_empty() {
                self.name_types(item, "block", &mut module);
                self.reject_repeated(item);
                own.push(item.clone());
            }
        }
        self.reject_duplicates(own.iter());
        self.types.push(module.types.into_iter().map(|(n, (full, _))| (n, Some(full))).collect());
        self.values.push(HashMap::new());
        for mut s in std::mem::take(stmts) {
            match &mut s {
                Stmt::Expr(e) => self.expr(e, ""),
                Stmt::Item(item) if !declared(item).is_empty() => {
                    self.lift(item.clone());
                    continue;
                }
                Stmt::Item(item) => {
                    let names = self.values_of(item, "");
                    // A value's own name means the outer one.
                    self.values.push(names.iter().filter(|(_, m)| m.is_some()).cloned().collect());
                    self.item(item, "");
                    self.values.pop();
                    self.values.last_mut().expect("inside the block").extend(names);
                }
            }
            stmts.push(s);
        }
        self.values.pop();
        self.types.pop();
    }

    fn sig(&mut self, members: &mut [SigMember]) {
        self.hides_types |= members.iter().any(|m| match &m.kind {
            SigMemberKind::Value { name, .. } => name.name.starts_with(char::is_uppercase),
            SigMemberKind::TypeMember { .. } => false,
        });
        let own: Vec<String> = members
            .iter()
            .map(|m| match &m.kind {
                SigMemberKind::Value { name, .. } | SigMemberKind::TypeMember { name, .. } => name.name.clone(),
            })
            .filter(|n| n.starts_with(char::is_uppercase))
            .collect();
        self.with_own_types(own.into_iter(), |l| {
            for m in members {
                let (SigMemberKind::Value { ty, .. } | SigMemberKind::TypeMember { ty, .. }) = &mut m.kind;
                l.ty(ty);
            }
        });
    }

    fn ty(&mut self, t: &mut TypeExpr) {
        match &mut t.kind {
            TypeKind::Named { path, args } => {
                self.path(path);
                args.iter_mut().for_each(|a| self.ty(a));
            }
            TypeKind::Var { args: xs, .. } | TypeKind::Tuple(xs) | TypeKind::Union(xs) | TypeKind::Inter(xs) => {
                xs.iter_mut().for_each(|x| self.ty(x));
            }
            TypeKind::Diff(a, b) => {
                self.ty(a);
                self.ty(b);
            }
            TypeKind::Fn { implicits, params, ret } => {
                self.sig(implicits);
                params.iter_mut().for_each(|p| self.ty(p));
                self.ty(ret);
            }
            TypeKind::Sig(members) => self.sig(members),
            TypeKind::Atom(_)
            | TypeKind::IntLit(_)
            | TypeKind::FloatLit(_)
            | TypeKind::StringLit(_)
            | TypeKind::Unit
            | TypeKind::Error => {}
        }
    }

    fn pat(&mut self, p: &mut Pat) {
        match &mut p.kind {
            PatKind::Ctor { path, args } => {
                self.path(path);
                args.iter_mut().for_each(|a| self.pat(a));
            }
            PatKind::Typed { pat, ty } => {
                self.pat(pat);
                self.ty(ty);
            }
            PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter_mut().for_each(|p| self.pat(p)),
            PatKind::List { items, rest } => {
                items.iter_mut().for_each(|p| self.pat(p));
                rest.iter_mut().for_each(|p| self.pat(p));
            }
            PatKind::Module(fields) => {
                for f in fields {
                    f.ty.iter_mut().for_each(|t| self.ty(t));
                    f.default.iter_mut().for_each(|d| self.expr(&mut d.value, ""));
                }
            }
            PatKind::Range { start, end, .. } => {
                self.expr(start, "");
                self.expr(end, "");
            }
            PatKind::As { pat, .. } => self.pat(pat),
            PatKind::Wild
            | PatKind::Bind(_)
            | PatKind::Int(_)
            | PatKind::Float(_)
            | PatKind::String(_)
            | PatKind::Atom(_)
            | PatKind::Unit
            | PatKind::Error => {}
        }
    }

    fn branches(&mut self, branches: &mut [Branch]) {
        for b in branches {
            let mut names: Vec<String> = b.as_name.iter().map(|n| n.name.clone()).collect();
            for p in &mut b.patterns {
                self.pat(p);
                names.extend(bound_names(p));
            }
            self.with_values(names, |l| {
                b.guard.iter_mut().for_each(|g| l.expr(g, ""));
                l.expr(&mut b.body, "");
            });
        }
    }

    /// `path` is the name of the definition that `e` is the value of.
    fn expr(&mut self, e: &mut Expr, path: &str) {
        match &mut e.kind {
            ExprKind::UpperIdent(name) => {
                let mut id = Ident { name: std::mem::take(name), span: e.span };
                self.rename(&mut id);
                *name = id.name;
            }
            ExprKind::Field { .. } => {
                if let Some(name) = field_path(e).and_then(|p| self.resolve(&p)) {
                    e.kind = ExprKind::UpperIdent(name);
                } else if let ExprKind::Field { target, .. } = &mut e.kind {
                    self.expr(target, "");
                }
            }
            ExprKind::Module { members } => self.members(members, path),
            ExprKind::Paren(x) => self.expr(x, path),
            ExprKind::Ascribe { expr, ty, .. } => {
                self.expr(expr, "");
                self.ty(ty);
            }
            ExprKind::MetaRead { target: x, .. } | ExprKind::Unary { expr: x, .. } | ExprKind::Postfix { expr: x, .. } => {
                self.expr(x, "");
            }
            ExprKind::Todo(x) => x.iter_mut().for_each(|x| self.expr(x, "")),
            ExprKind::String(parts) => {
                for p in parts {
                    if let StrPart::Interp(x) = p {
                        self.expr(x, "");
                    }
                }
            }
            ExprKind::Tuple(xs) => xs.iter_mut().for_each(|x| self.expr(x, "")),
            ExprKind::List { items, rest } => {
                items.iter_mut().for_each(|x| self.expr(x, ""));
                rest.iter_mut().for_each(|x| self.expr(x, ""));
            }
            ExprKind::Block { stmts, .. } => self.block(stmts),
            ExprKind::ImplicitApp { target, args } => {
                self.expr(target, "");
                for a in args {
                    if let ImplicitArg::Positional(x) | ImplicitArg::Named { value: x, .. } = a {
                        self.expr(x, "");
                    }
                }
            }
            ExprKind::App { callee, args } => {
                self.expr(callee, "");
                args.iter_mut().for_each(|x| self.expr(x, ""));
            }
            ExprKind::Binary { lhs: a, rhs: b, .. } | ExprKind::Range { start: a, end: b, .. } => {
                self.expr(a, "");
                self.expr(b, "");
            }
            ExprKind::Is { expr, target } => {
                self.expr(expr, "");
                match target {
                    IsTarget::Pat(p) => self.pat(p),
                    IsTarget::Type(t) => self.ty(t),
                }
            }
            ExprKind::Lambda { implicits, params, ret, body } => {
                self.sig(implicits);
                let mut names = Vec::new();
                for p in params {
                    self.pat(p);
                    names.extend(bound_names(p));
                }
                self.with_values(names, |l| {
                    ret.iter_mut().for_each(|t| l.ty(t));
                    l.repeated(|l| l.expr(body, ""));
                });
            }
            ExprKind::MultiLambda(branches) => self.repeated(|l| l.branches(branches)),
            ExprKind::Case { scrutinee, branches } | ExprKind::With { scrutinee, branches } => {
                self.expr(scrutinee, "");
                self.branches(branches);
            }
            ExprKind::If { cond, then_branch, else_branch } => {
                // What `is` binds isn't a known module. Hiding it in all of the `if` is safe:
                // such a path just goes to the type checker.
                let mut names = Vec::new();
                tested_names(cond, &mut names);
                self.with_values(names, |l| {
                    l.expr(cond, "");
                    l.expr(then_branch, "");
                    else_branch.iter_mut().for_each(|x| l.expr(x, ""));
                });
            }
            ExprKind::For { pat, source, body } => {
                self.expr(source, "");
                self.pat(pat);
                let names = bound_names(pat);
                self.with_values(names, |l| l.repeated(|l| l.expr(body, "")));
            }
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Atom(_)
            | ExprKind::Unit
            | ExprKind::Ident(_)
            | ExprKind::OpRef(_)
            | ExprKind::Hole
            | ExprKind::Import(_)
            | ExprKind::Error => {}
        }
    }
}

/// The names that the `is` tests of a condition bind.
fn tested_names(e: &Expr, out: &mut Vec<String>) {
    match &e.kind {
        ExprKind::Paren(x) | ExprKind::Unary { expr: x, .. } => tested_names(x, out),
        ExprKind::Binary { lhs, rhs, .. } => {
            tested_names(lhs, out);
            tested_names(rhs, out);
        }
        ExprKind::Is { target: IsTarget::Pat(p), .. } => out.extend(bound_names(p)),
        _ => {}
    }
}

/// `geo.inner.Circle` as a path, if it names a constructor.
fn field_path(e: &Expr) -> Option<Vec<Ident>> {
    fn go(e: &Expr, out: &mut Vec<Ident>) -> bool {
        match &e.kind {
            ExprKind::Ident(n) => {
                out.push(Ident { name: n.clone(), span: e.span });
                true
            }
            ExprKind::Field { target, field } => {
                let ok = go(target, out);
                out.push(field.clone());
                ok
            }
            _ => false,
        }
    }
    let mut path = Vec::new();
    let ok = go(e, &mut path) && path.last().is_some_and(|id| id.name.starts_with(char::is_uppercase));
    ok.then_some(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;
    use crate::span::FileId;

    fn lifted(src: &str) -> LiftResult {
        let parsed = parse(FileId(0), src);
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        lift_types(&parsed.file)
    }

    /// The types and constructors at the top of the file, once lifted.
    fn names(src: &str) -> Vec<String> {
        lifted(src).file.items.iter().flat_map(declared).map(|(id, _)| id.name.clone()).collect()
    }

    fn codes(src: &str) -> Vec<String> {
        lifted(src).diagnostics.iter().map(|d| d.code.to_string()).collect()
    }

    /// How the constructor that defines `name` is spelled after lifting.
    fn value_of(src: &str, name: &str) -> String {
        for item in lifted(src).file.items {
            let ItemKind::Def(Def { lhs: DefLhs::Name(id), body, .. }) = item.kind else { continue };
            if id.name == name {
                return match body.kind {
                    ExprKind::UpperIdent(n) => n,
                    ExprKind::Field { field, .. } => format!("a path to {}", field.name),
                    other => panic!("not a constructor: {other:?}"),
                };
            }
        }
        panic!("no `{name}`")
    }

    #[test]
    fn a_module_names_its_types() {
        assert_eq!(names("geo := { Shape ::= Dot | Sq Float; Pt :: Int }"), ["geo.Shape", "geo.Dot", "geo.Sq", "geo.Pt"]);
        assert_eq!(names("a := { b := { T :: Int } }"), ["a.b.T"]);
        assert_eq!(names("x := f { T :: Int }"), ["module.T"]);
        assert_eq!(names("x := (T :: Int; 1)"), ["block.T"]);
    }

    #[test]
    fn two_with_one_name_stay_apart() {
        assert_eq!(names("x := f { T :: Int } { T :: String }"), ["module.T", "module.T~2"]);
        assert_eq!(names("T :: Int\na := { T :: String }"), ["T", "a.T"]);
        assert_eq!(shown_name("module.T~2"), "T");
        assert_eq!(shown_name("a.b.T~private"), "a.b.T");
        assert_eq!(declared_name("a.b.T~private"), "T");
    }

    #[test]
    fn the_innermost_type_is_meant() {
        let ItemKind::TypeDef { body, .. } = &lifted("T :: Int\na := { T :: String; U :: T }").file.items[3].kind else {
            panic!("expected `U`")
        };
        let TypeKind::Named { path, .. } = &body.kind else { panic!("expected a name") };
        assert_eq!(path[0].name, "a.T");
    }

    #[test]
    fn a_plain_literal_is_resolved_and_a_signature_is_not() {
        assert_eq!(value_of("a := { T ::= A }\nx := a.A", "x"), "a.A");
        assert_eq!(value_of("a := { b := { T ::= A } }\nx := a.b.A", "x"), "a.b.A");
        assert_eq!(value_of("a :> S = { T ::= A }\nx := a.A", "x"), "a path to A");
        assert_eq!(value_of("a := {\n    @private\n    T ::= A\n}\nx := a.A", "x"), "a path to A");
        assert_eq!(value_of("a := { T ::= A }\nx := a.B", "x"), "a path to B");
    }

    #[test]
    fn a_local_value_hides_a_module() {
        let file = lifted("a := { T ::= A }\nf a := a.A\ng := (a := 1; a.A)").file;
        let text = format!("{:?}", &file.items[1..3]);
        assert!(!text.contains("\"a.A\""), "{text}");
    }

    #[test]
    fn reports_what_it_cannot_lift() {
        assert_eq!(codes("f () := (T ::= A; A)"), ["$localConstructor"]);
        assert_eq!(codes("f () := (T :: Int; 1)"), [""; 0]);
        assert_eq!(codes("a := { T :: Int; T :: String }"), ["$duplicateDefinition"]);
    }

    #[test]
    fn knows_whether_a_signature_hides_a_type() {
        assert!(lifted("S :: { T: Type }").file.hides_types);
        assert!(lifted("f () := (x :> { T: Type; v: T } = a; x)").file.hides_types);
        assert!(!lifted("S :: { T :: Int; v: T }").file.hides_types);
    }

    #[test]
    fn suggests_a_path_or_a_close_name() {
        assert_eq!(suggest_name("Circle", ["geo.Circle", "Cicle"]), Some("geo.Circle"));
        assert_eq!(suggest_name("Circel", ["geo.Circle", "Circle"]), Some("Circle"));
        assert_eq!(suggest_name("Circle", ["module.Circle", "a.Circle~2"]), None);
    }
}
