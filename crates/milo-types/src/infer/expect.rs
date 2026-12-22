//! `@expect_type = T` (see DESIGN.md, "Expected types").

use super::*;
use crate::{ExpectedType, TypeMatch};
use milo_syntax::{parse, FileId};

/// Where the printed form of an inferred type is parsed. No real file has this id.
const PRINTED: FileId = FileId(u32::MAX);

impl Checker {
    /// Compares each `@expect_type` with the type of its binding.
    pub(super) fn check_expected_types(&mut self, file: &File) {
        for item in &file.items {
            for a in item.attrs.iter().filter(|a| a.is("expect_type")) {
                let name = item_name(item);
                let binding = name.and_then(|n| self.top.iter().find(|b| b.name == n.name));
                let found = binding.map(|b| (b.scheme.clone(), self.s.display(&b.shown, true)));
                let outcome = match (&a.ty, found) {
                    (Some(te), Some((scheme, printed))) => Some((self.compare_types(te, &scheme, &printed), printed)),
                    _ => None,
                };
                self.expected.push(expected_type(item, a, outcome));
            }
        }
    }

    /// Only top-level bindings are compared: a local's type can mention the type variables
    /// of the function around it. An attribute that is never checked must not look like one
    /// that passes.
    pub(super) fn reject_expected_type(&mut self, item: &Item) {
        for a in item.attrs.iter().filter(|a| a.is("expect_type")) {
            self.expected.push(expected_type(item, a, None));
        }
    }

    /// Two types are the same if each accepts the other: every use of one is a use of the
    /// other. So the order of a union, the names of type variables, and aliases don't matter.
    fn compare_types(&mut self, te: &TypeExpr, scheme: &Scheme, printed: &str) -> TypeMatch {
        let (level, ty) = match scheme {
            Scheme::Mono(t) => (self.s.level, t.clone()),
            Scheme::Poly { level, ty } => (*level, ty.clone()),
        };
        self.s.level += 1;
        let at = self.s.level;
        // As written, whatever is wrong with the type itself is reported.
        let rigid = self.ty_of(te, &mut TvCtx::rigid().printed());
        let before = self.diags.len();
        let instance = self.s.instantiate(&ty, level, at, te.span);
        let fits = self.s.constrain(&instance, &rigid).is_ok();
        let found = if shows_unknown(printed) || printed.contains('…') { None } else { parse_type(printed) };
        let outcome = match (fits, found) {
            _ if matches!(rigid.kind, TyKind::Unknown) => TypeMatch::Unknown,
            (_, None) => TypeMatch::Unknown,
            (_, Some(found)) if same_text(te, &found, &mut Vec::new()) => TypeMatch::Same,
            (false, _) => TypeMatch::Different,
            (true, Some(found)) => {
                let flexible = self.ty_of(te, &mut TvCtx::flex(at).printed());
                let found = self.ty_of(&found, &mut TvCtx::rigid().printed());
                if self.s.constrain(&flexible, &found).is_ok() { TypeMatch::Same } else { TypeMatch::Narrower }
            }
        };
        self.diags.truncate(before);
        self.s.level -= 1;
        outcome
    }
}

/// Whether a printed type has a `?` that stands for an unknown type (`port?: Int` has none).
pub fn shows_unknown(printed: &str) -> bool {
    printed.split('?').skip(1).any(|after| !after.starts_with(':'))
}

fn expected_type(item: &Item, a: &Attr, outcome: Option<(TypeMatch, String)>) -> ExpectedType {
    ExpectedType {
        name: item_name(item).map_or_else(|| "<binding>".into(), |n| n.name.clone()),
        span: a.span,
        expected: a.ty.as_ref().map(|t| t.span),
        outcome,
    }
}

fn item_name(item: &Item) -> Option<&Ident> {
    match &item.kind {
        ItemKind::Def(Def { lhs: DefLhs::Name(id), .. })
        | ItemKind::Decl { name: id, .. }
        | ItemKind::TypeDef { name: id, .. }
        | ItemKind::QuickEnum { name: id, .. }
        | ItemKind::CtorHead(CtorDecl { name: id, .. }) => Some(id),
        _ => None,
    }
}

/// Whether two types are written the same way, up to the names of type variables. It is the
/// answer for a type copied from the compiler, however involved.
fn same_text<'a>(a: &'a TypeExpr, b: &'a TypeExpr, names: &mut Vec<(&'a str, &'a str)>) -> bool {
    let mut all = |xs: &'a [TypeExpr], ys: &'a [TypeExpr]| {
        xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| same_text(x, y, names))
    };
    match (&a.kind, &b.kind) {
        (TypeKind::Var { name: x, args: xs }, TypeKind::Var { name: y, args: ys }) => {
            if !all(xs, ys) {
                return false;
            }
            let known = names.iter().find(|(p, q)| p == x || q == y).copied();
            if known.is_none() {
                names.push((x, y));
            }
            known.is_none_or(|pair| pair == (x.as_str(), y.as_str()))
        }
        (TypeKind::Named { path: p, args: xs }, TypeKind::Named { path: q, args: ys }) => {
            // `geo.Shape` is one name in a file whose types are lifted, and two in a printed type.
            packages::shown_path(p) == packages::shown_path(q) && all(xs, ys)
        }
        (TypeKind::Fn { implicits: i, params: xs, ret: r }, TypeKind::Fn { implicits: j, params: ys, ret: s }) => {
            i.is_empty() && j.is_empty() && all(xs, ys) && same_text(r, s, names)
        }
        (TypeKind::Tuple(xs), TypeKind::Tuple(ys))
        | (TypeKind::Union(xs), TypeKind::Union(ys))
        | (TypeKind::Inter(xs), TypeKind::Inter(ys)) => all(xs, ys),
        (TypeKind::Diff(x, p), TypeKind::Diff(y, q)) => same_text(x, y, names) && same_text(p, q, names),
        (TypeKind::Sig(xs), TypeKind::Sig(ys)) => {
            xs.len() == ys.len()
                && xs.iter().all(|x| {
                    ys.iter().any(|y| match (&x.kind, &y.kind) {
                        (SigMemberKind::Value { name, optional, ty }, SigMemberKind::Value { name: n, optional: o, ty: t }) => {
                            n.name == name.name && o == optional && same_text(ty, t, names)
                        }
                        (SigMemberKind::TypeMember { name, ty }, SigMemberKind::TypeMember { name: n, ty: t }) => {
                            n.name == name.name && same_text(ty, t, names)
                        }
                        _ => false,
                    })
                })
        }
        (TypeKind::Atom(x), TypeKind::Atom(y)) => x == y,
        (TypeKind::IntLit(x), TypeKind::IntLit(y)) => x == y,
        (TypeKind::FloatLit(x), TypeKind::FloatLit(y)) => x == y,
        (TypeKind::StringLit(x), TypeKind::StringLit(y)) => x == y,
        (TypeKind::Unit, TypeKind::Unit) => true,
        _ => false,
    }
}

/// Parses a type printed by the solver.
fn parse_type(text: &str) -> Option<TypeExpr> {
    let parsed = parse(PRINTED, &format!("printed: {text}\n"));
    if !parsed.diagnostics.is_empty() {
        return None;
    }
    match parsed.file.items.into_iter().next()?.kind {
        ItemKind::Decl { ty, .. } => Some(ty),
        _ => None,
    }
}
