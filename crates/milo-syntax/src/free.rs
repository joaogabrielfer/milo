//! The names an expression reads from the scope around it.
//!
//! The members of a module see each other in any order, so the compiler has to know which
//! ones each member uses: to infer their types and to evaluate them in the right order.

use crate::ast::*;
use crate::names::TOP;
use crate::span::Span;
use std::collections::HashSet;

/// All of `geo.Shape`.
pub fn path_span(path: &[Ident]) -> Span {
    path[0].span.merge(path[path.len() - 1].span)
}

/// A lowercase name and where it is read.
pub type FreeName = (String, Span);

/// The names `e` reads from around it, in source order.
pub fn free_names(e: &Expr) -> Vec<FreeName> {
    let mut w = Walk::default();
    w.expr(e);
    w.out
}

/// The names a definition reads from around it. A function doesn't count its own name.
pub fn free_names_of_def(def: &Def) -> Vec<FreeName> {
    let mut w = Walk::default();
    w.def_body(def);
    w.out
}

/// What the type of a definition depends on.
#[derive(Default)]
pub struct Reads {
    /// Values, including the ones that types are read from (`geo` in `geo.Shape`).
    pub values: Vec<FreeName>,
    /// Types and constructors, by name.
    pub types: Vec<String>,
}

/// Like `free_names_of_def`, with the names in its types.
pub fn reads_of_def(def: &Def) -> Reads {
    let mut w = Walk { types: Some(Vec::new()), ..Walk::default() };
    w.def_body(def);
    Reads { values: w.out, types: w.types.unwrap_or_default() }
}

/// What some types depend on.
pub fn reads_of_types<'a>(types: impl IntoIterator<Item = &'a TypeExpr>) -> Reads {
    let mut w = Walk { types: Some(Vec::new()), ..Walk::default() };
    types.into_iter().for_each(|t| w.ty(t));
    Reads { values: w.out, types: w.types.unwrap_or_default() }
}

#[derive(Default)]
struct Walk {
    bound: Vec<HashSet<String>>,
    out: Vec<FreeName>,
    /// The type names read, if anyone wants them. Evaluation doesn't depend on types.
    types: Option<Vec<String>>,
}

/// The names a condition binds where it holds, and where it doesn't.
type CondNames = (Vec<String>, Vec<String>);

impl Walk {
    fn read(&mut self, name: &str, span: Span) {
        if !self.bound.iter().any(|s| s.contains(name)) {
            self.out.push((name.to_string(), span));
        }
    }

    fn type_path(&mut self, path: &[Ident]) {
        let Some(types) = &mut self.types else { return };
        match path {
            [id] => types.push(id.name.clone()),
            [root, ..] => match root.name.strip_prefix(TOP) {
                Some(top) => self.out.push((top.to_string(), root.span)),
                None => self.read(&root.name, root.span),
            },
            [] => {}
        }
    }

    fn ty(&mut self, t: &TypeExpr) {
        if self.types.is_none() {
            return;
        }
        match &t.kind {
            TypeKind::Named { path, args } => {
                self.type_path(path);
                args.iter().for_each(|a| self.ty(a));
            }
            TypeKind::Var { args: xs, .. } | TypeKind::Tuple(xs) | TypeKind::Union(xs) | TypeKind::Inter(xs) => {
                xs.iter().for_each(|x| self.ty(x));
            }
            TypeKind::Diff(a, b) => {
                self.ty(a);
                self.ty(b);
            }
            TypeKind::Fn { implicits, params, ret } => {
                self.scoped([], |w| {
                    w.implicits(implicits);
                    params.iter().chain([&**ret]).for_each(|x| w.ty(x));
                });
            }
            TypeKind::Sig(members) => {
                let before = self.types.as_ref().map_or(0, Vec::len);
                let mut own: HashSet<&str> = HashSet::new();
                for m in members {
                    let (SigMemberKind::Value { name, ty, .. } | SigMemberKind::TypeMember { name, ty, .. }) = &m.kind;
                    own.insert(&name.name);
                    let start = self.types.as_ref().map_or(0, Vec::len);
                    self.ty(ty);
                    if let (SigMemberKind::TypeMember { params, .. }, Some(types)) = (&m.kind, &mut self.types) {
                        let inside = types.split_off(start);
                        types.extend(inside.into_iter().filter(|n| !params.iter().any(|p| p.name.name == *n)));
                    }
                }
                // Its own types hide others.
                if let Some(types) = &mut self.types {
                    let inside = types.split_off(before);
                    types.extend(inside.into_iter().filter(|n| !own.contains(n.as_str())));
                }
            }
            TypeKind::Atom(_)
            | TypeKind::IntLit(_)
            | TypeKind::FloatLit(_)
            | TypeKind::StringLit(_)
            | TypeKind::Unit
            | TypeKind::Error => {}
        }
    }

    fn scoped(&mut self, names: impl IntoIterator<Item = String>, f: impl FnOnce(&mut Self)) {
        self.bound.push(names.into_iter().collect());
        f(self);
        self.bound.pop();
    }

    fn bind(&mut self, names: Vec<String>) {
        self.bound.last_mut().expect("inside a scope").extend(names);
    }

    /// Reads the expressions in a pattern and binds its names, left to right: a default sees
    /// the names before it.
    fn pat(&mut self, p: &Pat) {
        match &p.kind {
            PatKind::Bind(n) => self.bind(vec![n.clone()]),
            PatKind::Range { start, end, .. } => {
                self.expr(start);
                self.expr(end);
            }
            PatKind::Ctor { path, args } => {
                self.type_path(path);
                args.iter().for_each(|p| self.pat(p));
            }
            PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter().for_each(|p| self.pat(p)),
            PatKind::Typed { pat, ty } => {
                self.ty(ty);
                self.pat(pat);
            }
            PatKind::As { pat, name } => {
                self.pat(pat);
                self.bind(vec![name.name.clone()]);
            }
            PatKind::List { items, rest } => {
                items.iter().for_each(|p| self.pat(p));
                rest.iter().for_each(|p| self.pat(p));
            }
            PatKind::Module(fields) => {
                for f in fields {
                    f.ty.iter().for_each(|t| self.ty(t));
                    f.default.iter().for_each(|d| self.expr(&d.value));
                    self.bind(vec![f.bind.name.clone()]);
                }
            }
            PatKind::Wild
            | PatKind::Int(_)
            | PatKind::Float(_)
            | PatKind::String(_)
            | PatKind::Atom(_)
            | PatKind::Unit
            | PatKind::Error => {}
        }
    }

    fn implicits(&mut self, implicits: &[SigMember]) {
        for (name, ty) in implicit_params(implicits) {
            self.ty(ty);
            self.bind(vec![name.name.clone()]);
        }
    }

    fn def_body(&mut self, def: &Def) {
        let own = match &def.lhs {
            DefLhs::Name(id) if def.is_function() => vec![id.name.clone()],
            _ => Vec::new(),
        };
        // The right side of `{ x; y := x } := p` doesn't see the names it defines.
        if let DefLhs::Pat(p) = &def.lhs {
            self.scoped([], |w| w.pat(p));
        }
        self.scoped(own, |w| {
            w.implicits(&def.implicits);
            def.params.iter().for_each(|p| w.pat(p));
            def.ret.iter().for_each(|(_, t)| w.ty(t));
            w.expr(&def.body);
        });
    }

    fn item(&mut self, item: &Item) {
        match &item.kind {
            ItemKind::Def(def) => {
                self.def_body(def);
                match &def.lhs {
                    DefLhs::Name(id) => self.bind(vec![id.name.clone()]),
                    DefLhs::Pat(p) => self.bind(bound_names(p)),
                    DefLhs::Op(..) => {}
                }
            }
            ItemKind::ModuleDef { value: e, .. } | ItemKind::ImplicitDef { body: e, .. } | ItemKind::ImplicitStmt(e) => {
                self.expr(e);
            }
            ItemKind::Decl { ty, .. } => self.ty(ty),
            _ => {}
        }
    }

    fn cond(&mut self, e: &Expr) -> CondNames {
        match &e.kind {
            ExprKind::Paren(inner) => self.cond(inner),
            ExprKind::Unary { op: UnaryOp::Not, expr } => {
                let (then, otherwise) = self.cond(expr);
                (otherwise, then)
            }
            ExprKind::Binary { op: BinOp::And, lhs, rhs } => {
                let (mut then, _) = self.cond(lhs);
                let mut more = Vec::new();
                self.scoped(then.clone(), |w| more = w.cond(rhs).0);
                then.extend(more);
                (then, Vec::new())
            }
            ExprKind::Is { expr, target } => {
                self.expr(expr);
                match target {
                    IsTarget::Pat(p) => {
                        self.scoped([], |w| w.pat(p));
                        (bound_names(p), Vec::new())
                    }
                    IsTarget::Type(t) => {
                        self.ty(t);
                        Default::default()
                    }
                }
            }
            _ => {
                self.expr(e);
                Default::default()
            }
        }
    }

    fn branch(&mut self, b: &Branch) {
        self.scoped(b.as_name.iter().map(|n| n.name.clone()), |w| {
            b.patterns.iter().for_each(|p| w.pat(p));
            b.guard.iter().for_each(|g| w.expr(g));
            w.expr(&b.body);
        });
    }

    fn pun(&mut self, path: &[Ident]) {
        if let Some(first) = path.first() {
            self.read(&first.name, first.span);
        }
    }

    fn module(&mut self, members: &[ModuleMember]) {
        self.scoped(member_names(members), |w| {
            for m in members {
                match m {
                    ModuleMember::Spread(e, _) => w.expr(e),
                    ModuleMember::Type { global, .. } => w.types.iter_mut().for_each(|t| t.push(global.clone())),
                    ModuleMember::Pun { name, path, .. } => {
                        w.outside([name.name.clone()], |w| w.pun(path));
                    }
                    ModuleMember::Item(item) => match &item.kind {
                        ItemKind::Def(def) => match &def.lhs {
                            DefLhs::Name(id) if !def.is_function() => {
                                def.ret.iter().for_each(|(_, t)| w.ty(t));
                                w.outside([id.name.clone()], |w| w.expr(&def.body));
                            }
                            DefLhs::Pat(p) => w.outside(bound_names(p), |w| w.def_body(def)),
                            _ => w.def_body(def),
                        },
                        _ => w.item(item),
                    },
                }
            }
        });
    }

    /// A member with no parameters doesn't see what it defines: those names mean the outer ones.
    fn outside(&mut self, own: impl IntoIterator<Item = String>, f: impl FnOnce(&mut Self)) {
        let scope = self.bound.last_mut().expect("inside the module");
        let hidden: Vec<String> = own.into_iter().filter(|n| scope.remove(n)).collect();
        f(self);
        self.bind(hidden);
    }

    fn all<'a>(&mut self, es: impl IntoIterator<Item = &'a Expr>) {
        es.into_iter().for_each(|e| self.expr(e));
    }

    fn expr(&mut self, e: &Expr) {
        match &e.kind {
            ExprKind::Ident(n) => self.read(n, e.span),
            ExprKind::String(parts) => {
                for p in parts {
                    if let StrPart::Interp(x) = p {
                        self.expr(x);
                    }
                }
            }
            ExprKind::Todo(x) => self.all(x.as_deref()),
            ExprKind::Ascribe { expr, ty, .. } => {
                self.expr(expr);
                self.ty(ty);
            }
            ExprKind::Paren(x)
            | ExprKind::Field { target: x, .. }
            | ExprKind::MetaRead { target: x, .. }
            | ExprKind::Unary { expr: x, .. }
            | ExprKind::Postfix { expr: x, .. } => self.expr(x),
            ExprKind::Tuple(xs) => self.all(xs),
            ExprKind::List { items, rest } => self.all(items.iter().chain(rest.as_deref())),
            ExprKind::Block { stmts, .. } => self.scoped([], |w| {
                for s in stmts {
                    match s {
                        Stmt::Expr(x) => w.expr(x),
                        Stmt::Item(item) => w.item(item),
                    }
                }
            }),
            ExprKind::Module { members } => self.module(members),
            ExprKind::ImplicitApp { target, args } => {
                self.expr(target);
                for a in args {
                    match a {
                        ImplicitArg::Positional(x) | ImplicitArg::Named { value: x, .. } => self.expr(x),
                        ImplicitArg::Pun(path, _) => self.pun(path),
                    }
                }
            }
            ExprKind::App { callee, args } => {
                self.expr(callee);
                self.all(args);
            }
            ExprKind::Binary { lhs: a, rhs: b, .. } | ExprKind::Range { start: a, end: b, .. } => {
                self.expr(a);
                self.expr(b);
            }
            ExprKind::Is { .. } => {
                self.cond(e);
            }
            ExprKind::Lambda { implicits, params, ret, body } => self.scoped([], |w| {
                w.implicits(implicits);
                params.iter().for_each(|p| w.pat(p));
                ret.iter().for_each(|t| w.ty(t));
                w.expr(body);
            }),
            ExprKind::MultiLambda(branches) => branches.iter().for_each(|b| self.branch(b)),
            ExprKind::Case { scrutinee, branches } | ExprKind::With { scrutinee, branches } => {
                self.expr(scrutinee);
                branches.iter().for_each(|b| self.branch(b));
            }
            ExprKind::If { cond, then_branch, else_branch } => {
                let (then, otherwise) = self.cond(cond);
                self.scoped(then, |w| w.expr(then_branch));
                self.scoped(otherwise, |w| w.all(else_branch.as_deref()));
            }
            ExprKind::For { pat, source, body } => {
                self.expr(source);
                self.scoped([], |w| {
                    w.pat(pat);
                    w.expr(body);
                });
            }
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Atom(_)
            | ExprKind::Unit
            | ExprKind::OpRef(_)
            | ExprKind::Hole
            | ExprKind::Import(_)
            | ExprKind::Error => {}
            ExprKind::UpperIdent(n) => self.types.iter_mut().for_each(|t| t.push(n.clone())),
        }
    }
}

/// The names that a module literal defines, apart from what it spreads.
pub fn member_names(members: &[ModuleMember]) -> Vec<String> {
    let mut out = Vec::new();
    for m in members {
        match m {
            ModuleMember::Spread(..) | ModuleMember::Type { .. } => {}
            ModuleMember::Pun { name, .. } => out.push(name.name.clone()),
            ModuleMember::Item(item) => {
                if let ItemKind::Def(def) = &item.kind {
                    match &def.lhs {
                        DefLhs::Name(id) => out.push(id.name.clone()),
                        DefLhs::Pat(p) => out.extend(bound_names(p)),
                        DefLhs::Op(..) => {}
                    }
                }
            }
        }
    }
    out
}

/// The expression that a pun stands for: `cfg.port` in `{ =cfg.port }`.
pub fn pun_expr(path: &[Ident]) -> Expr {
    let mut e = Expr { kind: ExprKind::Ident(path[0].name.clone()), span: path[0].span };
    for field in &path[1..] {
        let span = e.span.merge(field.span);
        e = Expr { kind: ExprKind::Field { target: Box::new(e), field: field.clone() }, span };
    }
    e
}

/// The names a pattern binds.
pub fn bound_names(p: &Pat) -> Vec<String> {
    bound_idents(p).into_iter().map(|id| id.name).collect()
}

/// The names a pattern binds, each where it is first bound.
pub fn bound_idents(p: &Pat) -> Vec<Ident> {
    fn go(p: &Pat, out: &mut Vec<Ident>) {
        let mut add = |id: Ident| {
            if !out.iter().any(|o| o.name == id.name) {
                out.push(id);
            }
        };
        match &p.kind {
            PatKind::Bind(n) => add(Ident { name: n.clone(), span: p.span }),
            PatKind::Ctor { args: ps, .. } | PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter().for_each(|p| go(p, out)),
            PatKind::Typed { pat, .. } => go(pat, out),
            PatKind::As { pat, name } => {
                go(pat, out);
                if !out.iter().any(|o| o.name == name.name) {
                    out.push(name.clone());
                }
            }
            PatKind::List { items, rest } => {
                items.iter().for_each(|p| go(p, out));
                rest.iter().for_each(|p| go(p, out));
            }
            PatKind::Module(fields) => fields.iter().for_each(|f| add(f.bind.clone())),
            _ => {}
        }
    }
    let mut out = Vec::new();
    go(p, &mut out);
    out
}

/// Groups of definitions that depend on each other, each after the ones it depends on.
/// `deps[i]` are the ones that `i` depends on (Tarjan's algorithm).
pub fn strongly_connected(deps: &[Vec<usize>]) -> Vec<Vec<usize>> {
    struct St<'a> {
        deps: &'a [Vec<usize>],
        index: Vec<Option<usize>>,
        low: Vec<usize>,
        on_stack: Vec<bool>,
        stack: Vec<usize>,
        next: usize,
        out: Vec<Vec<usize>>,
    }
    fn visit(st: &mut St<'_>, v: usize) {
        st.index[v] = Some(st.next);
        st.low[v] = st.next;
        st.next += 1;
        st.stack.push(v);
        st.on_stack[v] = true;
        for &w in &st.deps[v] {
            match st.index[w] {
                None => {
                    visit(st, w);
                    st.low[v] = st.low[v].min(st.low[w]);
                }
                Some(iw) if st.on_stack[w] => st.low[v] = st.low[v].min(iw),
                _ => {}
            }
        }
        if Some(st.low[v]) == st.index[v] {
            let mut comp = Vec::new();
            loop {
                let w = st.stack.pop().unwrap();
                st.on_stack[w] = false;
                comp.push(w);
                if w == v {
                    break;
                }
            }
            comp.sort_unstable();
            st.out.push(comp);
        }
    }
    let n = deps.len();
    let mut st = St { deps, index: vec![None; n], low: vec![0; n], on_stack: vec![false; n], stack: Vec::new(), next: 0, out: Vec::new() };
    for v in 0..n {
        if st.index[v].is_none() {
            visit(&mut st, v);
        }
    }
    st.out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{parse, FileId};

    /// The free names of the definition `x := <src>`.
    fn free(src: &str) -> String {
        let parsed = parse(FileId(0), &format!("x := {src}\n"));
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let ItemKind::Def(def) = &parsed.file.items[0].kind else { panic!("not a definition") };
        let names: Vec<String> = free_names(&def.body).into_iter().map(|(n, _)| n).collect();
        names.join(" ")
    }

    #[test]
    fn scopes_hide_names() {
        assert_eq!(free("\\a (b, _) => a + b + c"), "c");
        assert_eq!(free("(a := a; b := a; b + d)"), "a d");
        assert_eq!(free("(f n := f (n - k); f 1)"), "k");
        assert_eq!(free("case v of | Some y if y > lo => y | None => z"), "v lo z");
        assert_eq!(free("if v is Some y and y > lo then y else y"), "v lo y");
        assert_eq!(free("if not (v is None) then a else b"), "v a b");
        assert_eq!(free("\"$(a) and $(b)\""), "a b");
        assert_eq!(free("for i in 0..<n => println i"), "n println");
    }

    #[test]
    fn module_members_see_each_other_but_a_value_not_itself() {
        assert_eq!(free("{ a := b; b := c }"), "c");
        assert_eq!(free("{ a := a; b := a }"), "a");
        assert_eq!(free("{ f n := f (n - 1) }"), "");
        assert_eq!(free("{ =port; =cfg.host; b := port }"), "port cfg");
        assert_eq!(free("{ ..base; b := 1 }"), "base");
        assert_eq!(free("\\{ from := 0; to := length xs } => from + to"), "length xs");
    }

    #[test]
    fn a_default_sees_the_names_before_it() {
        assert_eq!(free("\\n { a := n; b := a; c := d; d := 1 } => 0"), "d");
        assert_eq!(free("\\{ a := a } => a"), "a");
        assert_eq!(free("({ a; b := a } := p; b)"), "p");
        assert_eq!(free("{ { a; b := c } := a; c := b }"), "a");
        assert_eq!(free("case p of | { a; b := a } => b | _ => a"), "p a");
        assert_eq!(free("if p is { a := 1 } and a > b then a else c"), "p b c");
    }

    #[test]
    fn a_pattern_binds_each_name_once() {
        let parsed = parse(FileId(0), "[Some x, ..rest] | { x; rest?: Int } := p\n(a, _) as b := p\n");
        let names = |i: usize| {
            let ItemKind::Def(Def { lhs: DefLhs::Pat(p), .. }) = &parsed.file.items[i].kind else { panic!("not a pattern") };
            bound_names(p).join(" ")
        };
        assert_eq!(names(0), "x rest");
        assert_eq!(names(1), "a b");
    }
}
