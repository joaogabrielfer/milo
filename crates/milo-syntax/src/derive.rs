//! Writes the modules that `derive` stands for: `implicit Eq Point = derive` gets the `eq` that
//! compares `x` and `y`.
//!
//! This is done on the text, after `link` has given every type one name. What it makes is Milo like
//! any other, so the type checker finds the instance of each part with the usual search, and
//! nothing after it knows about `derive`. The text is parsed as a file of its own, and `Derived`
//! says what each piece of it is for, because errors in it are about the type.

use crate::ast::*;
use crate::diag::Diagnostic;
use crate::lift::name_implicit;
use crate::names::{declared_name, shown_name, DERIVE, PRELUDE, PRELUDE_TYPES};
use crate::parser::parse;
use crate::prelude::{ARITHMETIC, PRELUDE_FILE, TUPLES_FILE};
use crate::span::{FileId, Span};
use std::collections::{HashMap, HashSet};

/// The file that the spans of what is derived are in: for a program, for the prelude, and for its
/// tuples.
pub const DERIVED_FILE: FileId = FileId(u32::MAX - 2);
pub const DERIVED_PRELUDE_FILE: FileId = FileId(u32::MAX - 3);
pub const DERIVED_TUPLES_FILE: FileId = FileId(u32::MAX - 4);

/// The signatures that can be derived.
pub const DERIVABLE: &[&str] = &["Eq", "Ord", "Hash", "Showable"];

/// One `derive`, and where the text for it is.
#[derive(Debug, Clone, PartialEq)]
pub struct Derived {
    pub signature: String,
    /// The type that it is for, as it is declared: `Tree`.
    pub ty: String,
    /// The `derive`, or the name after `deriving`.
    pub at: Span,
    pub text: Span,
    pub parts: Vec<DerivedPart>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct DerivedPart {
    /// `the field `host``. `None` for the `equality` of a `Hash`.
    pub what: Option<String>,
    /// Its type in the declaration.
    pub at: Span,
    pub text: Span,
}

/// What to say about the type that is derived, for a mistake in what was written for it.
pub fn about_source(derived: &[Derived], mut d: Diagnostic) -> Diagnostic {
    let unwritten = |file| is_derived(file) || file == TUPLES_FILE;
    d.labels.retain(|l| !unwritten(l.span.file));
    let of = derived.iter().find(|x| x.text.file == d.span.file && x.text.start <= d.span.start && d.span.end <= x.text.end);
    let Some(of) = of else { return d };
    let part = of.parts.iter().find(|p| p.text.start <= d.span.start && d.span.end <= p.text.end);
    let mut about = Diagnostic::error("$cannotDerive", format!("`{}` can't be derived for `{}`", of.signature, of.ty), of.at).with_label(d.message);
    if let Some(part) = part.filter(|p| p.what.is_some()) {
        about = about.with_secondary(part.at, "this part needs it");
    }
    about.labels.append(&mut d.labels);
    about.help = d.help;
    about.notes = d.notes;
    about
}

/// Whether `file` only has what this module wrote.
pub fn is_derived(file: FileId) -> bool {
    [DERIVED_FILE, DERIVED_PRELUDE_FILE, DERIVED_TUPLES_FILE].contains(&file)
}

/// Whether `file` is part of the prelude.
pub fn is_prelude(file: FileId) -> bool {
    [PRELUDE_FILE, TUPLES_FILE, DERIVED_PRELUDE_FILE, DERIVED_TUPLES_FILE].contains(&file)
}

struct Field {
    /// The name in a module.
    name: String,
    optional: bool,
    ty: Option<TypeExpr>,
    at: Span,
}

struct Variant {
    ctor: String,
    parts: Vec<Field>,
}

/// What a type is made of.
enum Shape {
    Module(Vec<Field>),
    Tuple(Vec<Field>),
    Constructors(Vec<Variant>),
}

/// Why a type has no parts.
type Reason = (String, Option<String>);

/// Replaces each `derive` in the items with these spans. `file` is what the text is called.
pub(crate) fn expand(items: &mut [Item], inside: &HashSet<Span>, file: FileId) -> (Vec<Derived>, Vec<Diagnostic>) {
    if inside.is_empty() {
        return Default::default();
    }
    let may_derive = |i: &Item| matches!(i.kind, ItemKind::Def(_)) && inside.contains(&i.span);
    let mut w = Writer { file, ..Writer::default() };
    let mut types: Vec<Option<TypeExpr>> = Vec::new();
    {
        let table = Table::of(items);
        let mut sites: Vec<Site> = Vec::new();
        let mut copies: Vec<Item> = items.iter().filter(|i| may_derive(i)).cloned().collect();
        Sites { table: &table, visit: &mut |_, site| {
            sites.push(site);
            None
        } }.items(&mut copies);
        for site in &sites {
            let ty = w.site(site, &table);
            types.push(ty);
        }
    }
    let parsed = parse(file, &w.text);
    assert!(parsed.diagnostics.is_empty(), "what is derived has mistakes: {:?}\n{}", parsed.diagnostics, w.text);
    let mut made: HashMap<String, Expr> = HashMap::new();
    for mut item in parsed.file.items {
        w.rename_item(&mut item);
        let ItemKind::Def(Def { lhs: DefLhs::Name(id), body, .. }) = item.kind else { unreachable!("a definition for each") };
        made.insert(id.name, body);
    }
    let table = Table::default();
    let mut next = 0;
    let mut place = |e: &mut Expr, _: Site| {
        *e = made.remove(&format!("d{next}")).unwrap_or(Expr { kind: ExprKind::Error, span: e.span });
        next += 1;
        types[next - 1].take()
    };
    let mut to_visit: Vec<&mut Item> = items.iter_mut().filter(|i| may_derive(i)).collect();
    for item in &mut to_visit {
        Sites { table: &table, visit: &mut place }.items(std::slice::from_mut(*item));
    }
    (w.derived, w.diagnostics)
}

// ---- Finding them ------------------------------------------------------------------------

/// A `derive`, and what it is checked against.
struct Site {
    at: Span,
    ty: Option<TypeExpr>,
    /// The implicit parameters around it.
    implicits: Vec<SigMember>,
    /// The types of the module that it is in.
    own: HashMap<String, String>,
}

/// The types of a program.
#[derive(Default)]
struct Table<'a> {
    types: HashMap<&'a str, &'a ItemKind>,
    declared: HashMap<&'a str, &'a TypeExpr>,
}

impl<'a> Table<'a> {
    fn of(items: &'a [Item]) -> Self {
        let mut table = Self::default();
        for item in items {
            match &item.kind {
                kind @ (ItemKind::TypeDef { name, .. } | ItemKind::QuickEnum { name, .. }) => drop(table.types.insert(&name.name, kind)),
                kind @ ItemKind::CtorHead(decl) => drop(table.types.entry(&decl.name.name).or_insert(kind)),
                ItemKind::Decl { name, ty } => drop(table.declared.insert(&name.name, ty)),
                _ => {}
            }
        }
        table
    }

    /// The members of a signature, if it is written out somewhere.
    fn signature(&self, ty: &TypeExpr) -> Vec<(String, TypeExpr)> {
        self.fields(ty, 0).unwrap_or_default().into_iter().filter_map(|f| Some((f.name, f.ty?))).collect()
    }

    /// The fields of a module type.
    fn fields(&self, ty: &TypeExpr, depth: usize) -> Option<Vec<Field>> {
        if depth > 32 {
            return None;
        }
        let ty = ty.behind_pure();
        match &ty.kind {
            TypeKind::Sig(members) => Some(
                members
                    .iter()
                    .filter_map(|m| match &m.kind {
                        SigMemberKind::Value { name, optional, ty } => {
                            Some(Field { name: name.name.clone(), optional: *optional, ty: Some(ty.clone()), at: ty.span })
                        }
                        SigMemberKind::TypeMember { .. } => None,
                    })
                    .collect(),
            ),
            TypeKind::Inter(xs) => {
                let mut all: Vec<Field> = Vec::new();
                for x in xs {
                    for f in self.fields(x, depth + 1)? {
                        match all.iter_mut().find(|g| g.name == f.name) {
                            Some(g) => {
                                g.optional &= f.optional;
                                // It has both types, which `compare` can only be asked for as one.
                                g.ty = None;
                            }
                            None => all.push(f),
                        }
                    }
                }
                Some(all)
            }
            TypeKind::Named { path, .. } => match (&path[..], self.types.get(path.last()?.name.as_str())) {
                ([_], Some(ItemKind::TypeDef { params, body, .. })) => {
                    let mut fields = self.fields(body, depth + 1)?;
                    fields.iter_mut().for_each(|f| f.ty = f.ty.take().map(|t| applied(&t, params, ty)));
                    Some(fields)
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn shape(&self, ty: &TypeExpr, depth: usize) -> Result<Shape, Reason> {
        let none = |why: &str| Err((why.to_string(), None));
        let anonymous = |ty: &TypeExpr| Field { name: String::new(), optional: false, at: ty.span, ty: Some(ty.clone()) };
        let ty = ty.behind_pure();
        match &ty.kind {
            TypeKind::Unit => Ok(Shape::Tuple(Vec::new())),
            TypeKind::Tuple(xs) => Ok(Shape::Tuple(xs.iter().map(anonymous).collect())),
            TypeKind::Sig(members) if members.iter().any(|m| is_type_member(m)) => {
                none("a module with types of its own has more in it than values")
            }
            TypeKind::Sig(_) | TypeKind::Inter(_) => match self.fields(ty, depth) {
                Some(fields) => Ok(Shape::Module(fields)),
                None => none("it isn't one module"),
            },
            TypeKind::Union(_) => Err((
                "it is a union, which has no parts of its own".into(),
                Some("a union gets its `Eq`, `Hash` and `Showable` from those of its cases, without `deriving`".into()),
            )),
            TypeKind::Fn { .. } => none("it is a function"),
            TypeKind::Named { path, args } => {
                let [id] = &path[..] else {
                    return none("its definition is hidden by a signature here");
                };
                if depth > 32 {
                    return none("it is defined by itself");
                }
                match self.types.get(id.name.as_str()) {
                    Some(ItemKind::TypeDef { params, body, .. }) => self.shape(&applied(body, params, ty), depth + 1),
                    Some(ItemKind::QuickEnum { params, variants, .. }) => {
                        let of = |v: &CtorDecl| {
                            let mut v = variant(v);
                            v.parts.iter_mut().for_each(|p| p.ty = p.ty.take().map(|t| applied(&t, params, ty)));
                            v
                        };
                        Ok(Shape::Constructors(variants.iter().map(of).collect()))
                    }
                    Some(ItemKind::CtorHead(decl)) => {
                        let parts = args.iter().map(anonymous).collect();
                        Ok(Shape::Constructors(vec![Variant { ctor: decl.name.name.clone(), parts }]))
                    }
                    _ => match prelude_ctors(&id.name) {
                        Some(ctors) => {
                            let part = |ty: &TypeExpr| anonymous(ty);
                            let of = |(name, takes): &(&str, usize)| Variant { ctor: name.to_string(), parts: args.iter().take(*takes).map(part).collect() };
                            Ok(Shape::Constructors(ctors.iter().map(of).collect()))
                        }
                        None if PRELUDE_TYPES.contains(&id.name.as_str()) => none("it is built in, so it has no parts"),
                        None => none("its definition isn't known here"),
                    },
                }
            }
            _ => none("it has no parts"),
        }
    }
}

fn is_type_member(m: &SigMember) -> bool {
    match &m.kind {
        SigMemberKind::TypeMember { .. } => true,
        SigMemberKind::Value { name, .. } => name.name.starts_with(char::is_uppercase),
    }
}

/// The constructors of a type that no file declares, and how many of its arguments each has.
fn prelude_ctors(name: &str) -> Option<&'static [(&'static str, usize)]> {
    Some(match name {
        "Bool" => &[("False", 0), ("True", 0)],
        "Ordering" => &[("Less", 0), ("Equal", 0), ("Greater", 0)],
        "Option" => &[("Some", 1), ("None", 0)],
        "Some" => &[("Some", 1)],
        "None" => &[("None", 0)],
        "Ok" => &[("Ok", 1)],
        "Err" => &[("Err", 1)],
        _ => return None,
    })
}

fn variant(decl: &CtorDecl) -> Variant {
    let parts = decl.params.iter().map(|p| {
        let (ty, at) = match p {
            CtorParam::Type(ty) | CtorParam::Named { ty, .. } => (Some(ty.clone()), ty.span),
            CtorParam::Untyped(id) => (None, id.span),
        };
        Field { name: String::new(), optional: false, ty, at }
    });
    Variant { ctor: decl.name.name.clone(), parts: parts.collect() }
}

/// `body` with the arguments of `of` for the parameters.
fn applied(body: &TypeExpr, params: &[TypeParam], of: &TypeExpr) -> TypeExpr {
    let TypeKind::Named { args, .. } = &of.kind else { return body.clone() };
    let mut ty = body.clone();
    if params.len() == args.len() && !params.is_empty() {
        replace(&mut ty, &|name| params.iter().position(|p| p.name.name == name).map(|i| args[i].kind.clone()));
    }
    ty
}

/// Puts other types in the place of plain names. The spans stay.
fn replace(ty: &mut TypeExpr, by: &dyn Fn(&str) -> Option<TypeKind>) {
    if let TypeKind::Named { path, args } = &ty.kind {
        if let ([id], true) = (&path[..], args.is_empty()) {
            if let Some(kind) = by(&id.name) {
                ty.kind = kind;
                return;
            }
        }
    }
    match &mut ty.kind {
        TypeKind::Named { args: xs, .. } | TypeKind::Var { args: xs, .. } | TypeKind::Tuple(xs) | TypeKind::Union(xs) | TypeKind::Inter(xs) => {
            xs.iter_mut().for_each(|x| replace(x, by));
        }
        TypeKind::Diff(a, b) => {
            replace(a, by);
            replace(b, by);
        }
        TypeKind::Fn { params, ret, .. } => {
            params.iter_mut().for_each(|x| replace(x, by));
            replace(ret, by);
        }
        TypeKind::Sig(members) => {
            for m in members {
                let (SigMemberKind::Value { ty, .. } | SigMemberKind::TypeMember { ty, .. }) = &mut m.kind;
                replace(ty, by);
            }
        }
        TypeKind::Atom(_) | TypeKind::IntLit(_) | TypeKind::FloatLit(_) | TypeKind::StringLit(_) | TypeKind::Unit | TypeKind::Error => {}
    }
}

/// Whether two types are written the same way.
fn same(a: &TypeExpr, b: &TypeExpr) -> bool {
    let (xs, ys) = (a.children(), b.children());
    let head = match (&a.kind, &b.kind) {
        (TypeKind::Named { path: p, .. }, TypeKind::Named { path: q, .. }) => {
            p.len() == q.len() && p.iter().zip(q).all(|(x, y)| x.name == y.name)
        }
        (TypeKind::Var { name: x, .. }, TypeKind::Var { name: y, .. }) => x == y,
        (TypeKind::Tuple(_), TypeKind::Tuple(_)) | (TypeKind::Unit, TypeKind::Unit) => true,
        (TypeKind::Atom(x), TypeKind::Atom(y)) => x == y,
        _ => false,
    };
    head && xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| same(x, y))
}

/// Walks definitions, and visits each `derive` in the same order every time.
struct Sites<'t, 'a> {
    table: &'t Table<'a>,
    /// Returns the type that the definition should say, if it doesn't.
    visit: &'t mut dyn FnMut(&mut Expr, Site) -> Option<TypeExpr>,
}

fn is_derive(e: &Expr) -> bool {
    matches!(&e.kind, ExprKind::Ident(n) if n == DERIVE)
}

impl Sites<'_, '_> {
    fn items(&mut self, items: &mut [Item]) {
        for item in items {
            if let ItemKind::Def(def) = &mut item.kind {
                let declared = match &def.lhs {
                    DefLhs::Name(id) => self.table.declared.get(id.name.as_str()).map(|t| (*t).clone()),
                    _ => None,
                };
                self.def(def, declared, &HashMap::new());
            }
        }
    }

    fn def(&mut self, def: &mut Def, declared: Option<TypeExpr>, own: &HashMap<String, String>) {
        let ty = def.ret.as_ref().map(|(_, t)| t.clone()).or(declared);
        let body = &mut def.body;
        let ty = ty.filter(|_| def.params.is_empty());
        if is_derive(body) {
            let site = Site { at: body.span, ty, implicits: def.implicits.clone(), own: own.clone() };
            if let (Some(ty), None) = ((self.visit)(body, site), &def.ret) {
                def.ret = Some((AscribeKind::Transparent, ty));
            }
        } else {
            self.expr(body, ty.as_ref());
        }
    }

    fn all<'e>(&mut self, es: impl IntoIterator<Item = &'e mut Expr>) {
        es.into_iter().for_each(|e| self.expr(e, None));
    }

    fn expr(&mut self, e: &mut Expr, ty: Option<&TypeExpr>) {
        if is_derive(e) {
            let site = Site { at: e.span, ty: ty.cloned(), implicits: Vec::new(), own: HashMap::new() };
            (self.visit)(e, site);
            return;
        }
        match &mut e.kind {
            ExprKind::Module { members } => self.members(members, ty),
            ExprKind::Paren(x) => self.expr(x, ty),
            ExprKind::Ascribe { expr, ty, .. } => self.expr(expr, Some(ty)),
            ExprKind::Block { stmts, .. } => {
                let declared: HashMap<String, TypeExpr> = stmts.iter().filter_map(|s| if let Stmt::Item(i) = s { declaration(i) } else { None }).collect();
                for s in stmts {
                    match s {
                        Stmt::Expr(x) => self.expr(x, None),
                        Stmt::Item(Item { kind: ItemKind::Def(def), .. }) => self.def(def, declared_as(def, &declared), &HashMap::new()),
                        Stmt::Item(_) => {}
                    }
                }
            }
            ExprKind::Todo(x) => self.all(x.as_deref_mut()),
            ExprKind::String(parts) => self.all(parts.iter_mut().filter_map(|p| if let StrPart::Interp(x) = p { Some(x) } else { None })),
            ExprKind::Tuple(xs) => self.all(xs),
            ExprKind::List { items, rest } => self.all(items.iter_mut().chain(rest.as_deref_mut())),
            ExprKind::Field { target: x, .. }
            | ExprKind::MetaRead { target: x, .. }
            | ExprKind::Unary { expr: x, .. }
            | ExprKind::Is { expr: x, .. }
            | ExprKind::Postfix { expr: x, .. }
            | ExprKind::Lambda { body: x, .. } => self.expr(x, None),
            ExprKind::ImplicitApp { target, args } => {
                self.expr(target, None);
                self.all(args.iter_mut().filter_map(|a| match a {
                    ImplicitArg::Positional(x) | ImplicitArg::Named { value: x, .. } => Some(x),
                    ImplicitArg::Pun(..) => None,
                }));
            }
            ExprKind::App { callee, args } => {
                self.expr(callee, None);
                self.all(args);
            }
            ExprKind::Binary { lhs: a, rhs: b, .. } | ExprKind::Range { start: a, end: b, .. } => self.all([&mut **a, &mut **b]),
            ExprKind::For { source, body, .. } => self.all([&mut **source, &mut **body]),
            ExprKind::MultiLambda(branches) => self.branches(branches),
            ExprKind::Case { scrutinee, branches } | ExprKind::With { scrutinee, branches } => {
                self.expr(scrutinee, None);
                self.branches(branches);
            }
            ExprKind::If { cond, then_branch, else_branch } => self.all([&mut **cond, &mut **then_branch].into_iter().chain(else_branch.as_deref_mut())),
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Atom(_)
            | ExprKind::Unit
            | ExprKind::Ident(_)
            | ExprKind::UpperIdent(_)
            | ExprKind::OpRef(_)
            | ExprKind::Hole
            | ExprKind::Import(_)
            | ExprKind::Error => {}
        }
    }

    fn branches(&mut self, branches: &mut [Branch]) {
        for b in branches {
            self.all(b.guard.as_mut());
            self.expr(&mut b.body, None);
        }
    }

    fn members(&mut self, members: &mut [ModuleMember], ty: Option<&TypeExpr>) {
        let mut declared: HashMap<String, TypeExpr> = ty.map(|t| self.table.signature(t)).unwrap_or_default().into_iter().collect();
        let mut own = HashMap::new();
        for m in members.iter() {
            match m {
                ModuleMember::Item(item) => declared.extend(declaration(item)),
                ModuleMember::Type { name, global, ctor: false, .. } => drop(own.insert(name.name.clone(), global.clone())),
                _ => {}
            }
        }
        for m in members {
            match m {
                ModuleMember::Item(Item { kind: ItemKind::Def(def), .. }) => self.def(def, declared_as(def, &declared), &own),
                ModuleMember::Spread(x, _) => self.expr(x, None),
                _ => {}
            }
        }
    }
}

fn declaration(item: &Item) -> Option<(String, TypeExpr)> {
    if let ItemKind::Decl { name, ty } = &item.kind { Some((name.name.clone(), ty.clone())) } else { None }
}

fn declared_as(def: &Def, declared: &HashMap<String, TypeExpr>) -> Option<TypeExpr> {
    if let DefLhs::Name(id) = &def.lhs { declared.get(&id.name).cloned() } else { None }
}

// ---- Writing them ------------------------------------------------------------------------

#[derive(Default)]
struct Writer {
    file: FileId,
    text: String,
    /// The constructor that each `C0` is, and the implicit parameter that each `p0` is.
    ctors: Vec<String>,
    params: Vec<String>,
    /// The field that each `f0_x1` is, which is called `x1` in the text.
    fields: Vec<String>,
    /// The type that each `T0` is.
    types: Vec<TypeExpr>,
    /// How many `derive`s there have been.
    count: usize,
    derived: Vec<Derived>,
    diagnostics: Vec<Diagnostic>,
}

/// The type that is being derived for, whose own members can be used for parts like it.
struct Own<'a> {
    ty: &'a TypeExpr,
    at: Span,
}

impl Writer {
    /// Writes one. Returns the type that it is checked against, in the names of the program.
    fn site(&mut self, site: &Site, table: &Table) -> Option<TypeExpr> {
        let index = self.count;
        self.count += 1;
        let fail = |w: &mut Self, message: String, label: &str, help: Option<String>| {
            let mut d = Diagnostic::error("$cannotDerive", message, site.at).with_label(label);
            d.help.extend(help);
            w.diagnostics.push(d);
            None
        };
        let asked = site.ty.as_ref().and_then(|t| if let TypeKind::Named { path, args } = &t.kind { Some((path, &args[..])) } else { None });
        let Some((path, args)) = asked else {
            let help = "say what it is for, as in `implicit Eq Point = derive`".to_string();
            return fail(self, "nothing says what `derive` should build".into(), "its type isn't written here", Some(help));
        };
        let name = path.last().map_or("", |id| id.name.as_str());
        let ([_], [of], true) = (&path[..], args, DERIVABLE.contains(&name)) else {
            let known = path.len() > 1 || table.types.contains_key(name) || PRELUDE_TYPES.contains(&name);
            if known {
                let shown = path.iter().map(|id| shown_name(&id.name)).collect::<Vec<_>>().join(".");
                let help = format!("write the module, as in `implicit {shown} … = {{ … }}`. `Eq`, `Ord`, `Hash` and `Showable` can be derived");
                fail(self, format!("`{shown}` can't be derived"), "a type doesn't say how to do this one", Some(help));
            }
            return None;
        };
        let mut of = of.clone();
        replace(&mut of, &|n| {
            let global = site.own.get(n)?;
            Some(TypeKind::Named { path: vec![Ident { name: global.clone(), span: site.at }], args: Vec::new() })
        });
        let ty = match &of.kind {
            TypeKind::Named { path, .. } => path.last().map_or(String::new(), |id| id.name.clone()),
            _ => String::new(),
        };
        let shape = match table.shape(&of, 0) {
            Ok(shape) => shape,
            Err((why, help)) => {
                let of = if ty.is_empty() { String::new() } else { format!(" for `{ty}`") };
                return fail(self, format!("`{name}` can't be derived{of}"), &why, help);
            }
        };
        let start = self.text.len();
        self.derived.push(Derived { signature: name.into(), ty, at: site.at, text: Span::new(self.file, 0, 0), parts: Vec::new() });
        let own = Own { ty: &of, at: site.at };
        self.push(&format!("d{index} := {{\n"));
        match name {
            "Eq" => self.eq(&shape, &own),
            "Ord" => self.ord(&shape, &own),
            "Hash" => self.hash(&shape, &own, &site.implicits),
            _ => self.showable(&shape, &own),
        }
        self.push("}\n");
        let text = Span::new(self.file, start as u32, self.text.len() as u32);
        self.derived.last_mut().expect("just added").text = text;
        let whole = site.ty.as_ref()?;
        Some(TypeExpr { kind: TypeKind::Named { path: path.clone(), args: vec![of] }, span: whole.span })
    }

    fn push(&mut self, s: &str) {
        self.text.push_str(s);
    }

    /// Writes something that needs the instance of a part.
    fn part(&mut self, what: Option<String>, at: Span, f: impl FnOnce(&mut Self)) {
        let start = self.text.len() as u32;
        f(self);
        let text = Span::new(self.file, start, self.text.len() as u32);
        self.derived.last_mut().expect("something is being derived").parts.push(DerivedPart { what, at, text });
    }

    fn ctor(&mut self, name: &str) -> String {
        self.ctors.push(name.to_string());
        format!("C{}", self.ctors.len() - 1)
    }

    /// `C0 x1 x2`
    fn pattern(&mut self, v: &Variant, letter: char) -> String {
        let names: String = (1..=v.parts.len()).map(|i| format!(" {letter}{i}")).collect();
        self.ctor(&v.ctor) + &names
    }

    /// Each part with what reads it from the values `a` and `b`, or from the names that a pattern
    /// gave them.
    fn parts_of<'s>(of: &str, fields: &'s [Field]) -> Vec<(&'s Field, String, String, String)> {
        let last = fields.len();
        let optional = has_optional(fields);
        let read = |(i, f): (usize, &'s Field)| match f.name.as_str() {
            name if optional => (f, format!("x{}", i + 1), format!("y{}", i + 1), format!("the field `{name}`")),
            "" => {
                let i = i + 1;
                let nth = match (i, last) {
                    (_, 1) => "the value".to_string(),
                    (1, _) => "the first value".to_string(),
                    (2, _) => "the second value".to_string(),
                    (3, _) => "the third value".to_string(),
                    _ => format!("value {i}"),
                };
                let of = if of.is_empty() { String::new() } else { format!(" of `{}`", shown_name(of)) };
                (f, format!("x{i}"), format!("y{i}"), format!("{nth}{of}"))
            }
            name => (f, format!("a.{name}"), format!("b.{name}"), format!("the field `{name}`")),
        };
        fields.iter().enumerate().map(read).collect()
    }

    /// The function for a part: the one being written for a part of the same type.
    fn function(own: &Own, f: &Field, member: &'static str, of_part: &'static str) -> &'static str {
        let itself = !f.optional && f.ty.as_ref().is_some_and(|t| same(t, own.ty));
        if itself { member } else { of_part }
    }

    /// `(x1, x2)`, or `a` for a module. A field that may be absent is only read by a pattern.
    fn parameter(&mut self, shape: &Shape, own: &Own, letter: char, name: &str) -> String {
        match shape {
            Shape::Module(fields) if has_optional(fields) => {
                let mut all = Vec::new();
                for (i, f) in fields.iter().enumerate() {
                    let mut field = format!("f{}_{letter}{}", self.fields.len(), i + 1);
                    self.fields.push(f.name.clone());
                    if let (true, Some(ty)) = (f.optional, &f.ty) {
                        field += &format!("?: T{}", self.types.len());
                        self.types.push(ty.clone());
                    }
                    all.push(field);
                }
                format!("{{ {} }}", all.join("; "))
            }
            Shape::Tuple(xs) if xs.is_empty() => "_".into(),
            Shape::Tuple(xs) => format!("({})", (1..=xs.len()).map(|i| format!("{letter}{i}")).collect::<Vec<_>>().join(", ")),
            Shape::Module(xs) if xs.is_empty() => "_".into(),
            // The type is known, but a long `case` is checked much faster when it is written. A
            // `'T` here would be another one than that of the instance.
            Shape::Constructors(_) if own.ty.type_vars().is_empty() => {
                self.types.push(own.ty.clone());
                format!("({name}: T{})", self.types.len() - 1)
            }
            _ => name.into(),
        }
    }

    // ---- `Eq` ----------------------------------------------------------------------------

    fn eq(&mut self, shape: &Shape, own: &Own) {
        let (a, b) = (self.parameter(shape, own, 'x', "a"), self.parameter(shape, own, 'y', "b"));
        self.push(&format!("    eq {a} {b} = "));
        match shape {
            Shape::Module(fields) | Shape::Tuple(fields) => self.all_equal("", fields, own),
            Shape::Constructors(variants) => {
                self.push("case a of");
                for v in variants {
                    let (left, right) = (self.pattern(v, 'x'), self.pattern(v, 'y'));
                    self.push(&format!("\n        | {left} => (case b of | {right} => "));
                    self.all_equal(&v.ctor, &v.parts, own);
                    self.push(if variants.len() > 1 { " | _ => False)" } else { ")" });
                }
            }
        }
        self.push("\n");
    }

    fn all_equal(&mut self, of: &str, fields: &[Field], own: &Own) {
        if fields.is_empty() {
            self.push("True");
        }
        for (i, (f, x, y, what)) in Self::parts_of(of, fields).into_iter().enumerate() {
            self.push(if i > 0 { " and " } else { "" });
            let function = Self::function(own, f, "eq", "eq_part");
            self.part(Some(what), f.at, |w| w.push(&format!("{function} {x} {y}")));
        }
    }

    // ---- `Ord` ---------------------------------------------------------------------------

    fn ord(&mut self, shape: &Shape, own: &Own) {
        let (a, b) = (self.parameter(shape, own, 'x', "a"), self.parameter(shape, own, 'y', "b"));
        match shape {
            Shape::Module(fields) | Shape::Tuple(fields) => {
                self.push(&format!("    compare {a} {b} = "));
                self.first_different("", fields, own);
            }
            Shape::Constructors(variants) => {
                if variants.iter().all(|v| v.parts.is_empty()) {
                    self.push(&format!("    compare {a} {b} = compare_places (place_of a) (place_of b)"));
                } else {
                    self.push(&format!("    compare {a} {b} = case a of"));
                    for (i, v) in variants.iter().enumerate() {
                        let (left, right) = (self.pattern(v, 'x'), self.pattern(v, 'y'));
                        self.push(&format!("\n        | {left} => (case b of | {right} => "));
                        self.first_different(&v.ctor, &v.parts, own);
                        self.push(&if variants.len() > 1 { format!(" | _ => compare_places {i} (place_of b))") } else { ")".into() });
                    }
                }
                if variants.len() > 1 || variants[0].parts.is_empty() {
                    self.push("\n    place_of x := case x of");
                    for (i, v) in variants.iter().enumerate() {
                        let ctor = self.ctor(&v.ctor);
                        self.push(&format!("\n        | {ctor}{} => {i}", " _".repeat(v.parts.len())));
                    }
                }
            }
        }
        self.push("\n");
    }

    fn first_different(&mut self, of: &str, fields: &[Field], own: &Own) {
        if fields.is_empty() {
            self.push("Equal");
        }
        for (i, (f, x, y, what)) in Self::parts_of(of, fields).into_iter().enumerate() {
            let last = i + 1 == fields.len();
            let function = Self::function(own, f, "compare", "compare_part");
            self.push(if last { "" } else { "(case " });
            self.part(Some(what), f.at, |w| w.push(&format!("{function} {x} {y}")));
            self.push(if last { "" } else { " of | Equal => " });
        }
        self.push(&" | other => other)".repeat(fields.len().saturating_sub(1)));
    }

    // ---- `Hash` --------------------------------------------------------------------------

    fn hash(&mut self, shape: &Shape, own: &Own, implicits: &[SigMember]) {
        self.push("    equality = (");
        // What the caller gives is a `Hash 'T`, and the `Eq` of the type needs an `Eq 'T`.
        for (name, ty) in implicit_params(implicits) {
            if matches!(&ty.kind, TypeKind::Named { path, .. } if matches!(&path[..], [id] if id.name == "Hash")) {
                self.params.push(name.name.clone());
                self.push(&format!("implicit p{}.equality; ", self.params.len() - 1));
            }
        }
        self.part(None, own.at, |w| w.push("summon"));
        let a = self.parameter(shape, own, 'x', "a");
        self.push(&format!(")\n    hash {a} = "));
        match shape {
            Shape::Module(fields) | Shape::Tuple(fields) => self.mixed(0, "", fields, own),
            Shape::Constructors(variants) => {
                self.push("case a of");
                for (i, v) in variants.iter().enumerate() {
                    let left = self.pattern(v, 'x');
                    self.push(&format!("\n        | {left} => "));
                    self.mixed(i, &v.ctor, &v.parts, own);
                }
            }
        }
        self.push("\n");
    }

    fn mixed(&mut self, from: usize, of: &str, fields: &[Field], own: &Own) {
        self.push(&"mix (".repeat(fields.len()));
        self.push(&from.to_string());
        for (f, x, _, what) in Self::parts_of(of, fields) {
            self.push(") (");
            let function = Self::function(own, f, "hash", "hash_part");
            self.part(Some(what), f.at, |w| w.push(&format!("{function} {x}")));
            self.push(")");
        }
    }

    // ---- `Showable` ----------------------------------------------------------------------

    fn showable(&mut self, shape: &Shape, own: &Own) {
        let a = self.parameter(shape, own, 'x', "a");
        self.push(&format!("    show {a} = "));
        let shown = |w: &mut Self, f: &Field, x: &str, what: String, place: &str| {
            let function = Self::function(own, f, "inside", "shown_part");
            w.part(Some(what), f.at, |w| w.push(&format!("{function} {x} {place}")));
        };
        match shape {
            Shape::Tuple(fields) => {
                self.push("\"(\"");
                for (i, (f, x, _, what)) in Self::parts_of("", fields).into_iter().enumerate() {
                    self.push(if i > 0 { " <> \", \" <> " } else { " <> " });
                    shown(self, f, &x, what, "$item");
                }
                self.push(" <> \")\"\n");
            }
            Shape::Module(fields) if fields.is_empty() => self.push("\"{}\"\n"),
            Shape::Module(fields) => {
                let optional = has_optional(fields);
                self.push(if optional { "in_braces (" } else { "\"{ \"" });
                for (i, (f, x, _, what)) in Self::parts_of("", fields).into_iter().enumerate() {
                    let name = &f.name;
                    if !optional {
                        let before = if i > 0 { "; " } else { "" };
                        self.push(&format!(" <> \"{before}{name} = \" <> "));
                        shown(self, f, &x, what, "$item");
                    } else if f.optional {
                        self.push(&format!("{}(case {x} of | Some x => \"; {name} = \" <> ", if i > 0 { " <> " } else { "" }));
                        // The value is shown, not that it is there.
                        self.part(Some(what), f.at, |w| w.push("shown_part x $item"));
                        self.push(" | None => \"\")");
                    } else {
                        self.push(&format!("{}\"; {name} = \" <> ", if i > 0 { " <> " } else { "" }));
                        shown(self, f, &x, what, "$item");
                    }
                }
                self.push(if optional { ")\n" } else { " <> \" }\"\n" });
            }
            Shape::Constructors(variants) => {
                self.push("case a of");
                for v in variants {
                    let (left, name) = (self.pattern(v, 'x'), declared_name(&v.ctor));
                    self.push(&format!("\n        | {left} => \"{name}\""));
                    for (f, x, _, what) in Self::parts_of(&v.ctor, &v.parts) {
                        self.push(" <> \" \" <> ");
                        shown(self, f, &x, what, "$argument");
                    }
                }
                let (plain, more): (Vec<&Variant>, Vec<&Variant>) = variants.iter().partition(|v| v.parts.is_empty());
                if !more.is_empty() {
                    let a = self.parameter(shape, own, 'x', "a");
                    self.push(&format!("\n    inside {a} place = "));
                    if !plain.is_empty() {
                        self.push("case a of");
                        for v in plain {
                            let ctor = self.ctor(&v.ctor);
                            self.push(&format!("\n        | {ctor} => show a"));
                        }
                        self.push("\n        | _ => ");
                    }
                    self.push("in_parentheses place (show a)");
                }
                self.push("\n");
            }
        }
    }

    // ---- Names ---------------------------------------------------------------------------

    /// Gives the text the names that nobody can write.
    fn rename_item(&self, item: &mut Item) {
        name_implicit(item, "");
        if let ItemKind::Def(def) = &mut item.kind {
            def.params.iter_mut().for_each(|p| self.rename_pat(p));
            self.rename(&mut def.body);
        }
    }

    fn rename(&self, e: &mut Expr) {
        match &mut e.kind {
            ExprKind::Ident(name) => {
                let param = name.strip_prefix('p').and_then(|n| n.parse::<usize>().ok()).and_then(|i| self.params.get(i));
                match param {
                    Some(p) => *name = p.clone(),
                    None if PARTS.iter().any(|(_, names)| names.contains(&name.as_str())) => *name = format!("{PRELUDE}.{name}"),
                    None => {}
                }
            }
            ExprKind::Module { members } => {
                for m in members {
                    if let ModuleMember::Item(item) = m {
                        self.rename_item(item);
                    }
                }
            }
            ExprKind::Block { stmts, .. } => {
                for s in stmts {
                    match s {
                        Stmt::Item(item) => self.rename_item(item),
                        Stmt::Expr(x) => self.rename(x),
                    }
                }
            }
            ExprKind::Field { target: x, .. } | ExprKind::Paren(x) => self.rename(x),
            ExprKind::App { callee, args } => {
                self.rename(callee);
                args.iter_mut().for_each(|x| self.rename(x));
            }
            ExprKind::Binary { lhs, rhs, .. } => {
                self.rename(lhs);
                self.rename(rhs);
            }
            ExprKind::Case { scrutinee, branches } => {
                self.rename(scrutinee);
                for b in branches {
                    b.patterns.iter_mut().for_each(|p| self.rename_pat(p));
                    self.rename(&mut b.body);
                }
            }
            _ => {}
        }
    }

    fn rename_pat(&self, p: &mut Pat) {
        match &mut p.kind {
            PatKind::Ctor { path, args } => {
                if let [id] = &mut path[..] {
                    if let Some(i) = id.name.strip_prefix('C').and_then(|n| n.parse::<usize>().ok()) {
                        id.name = self.ctors[i].clone();
                    }
                }
                args.iter_mut().for_each(|a| self.rename_pat(a));
            }
            PatKind::Tuple(ps) => ps.iter_mut().for_each(|a| self.rename_pat(a)),
            PatKind::Typed { ty, .. } => self.rename_type(ty),
            PatKind::Module(fields) => {
                for f in fields {
                    let (field, bind) = f.name.name[1..].split_once('_').expect("`f0_x1`");
                    let field = self.fields[field.parse::<usize>().expect("a number")].clone();
                    f.bind.name = bind.to_string();
                    f.name.name = field;
                    f.ty.iter_mut().for_each(|ty| self.rename_type(ty));
                }
            }
            _ => {}
        }
    }

    /// `T0`
    fn rename_type(&self, ty: &mut TypeExpr) {
        let TypeKind::Named { path, .. } = &ty.kind else { unreachable!("`T0`") };
        *ty = self.types[path[0].name[1..].parse::<usize>().expect("a number")].clone();
    }
}

/// The module for a union, made from the modules of its cases, which are called `names`. `tests`
/// tell the cases apart. A union without cases has no values, so any module does.
pub fn union_module(signature: &str, tests: &[TypeExpr], names: &[String]) -> Expr {
    let of = |arm: &dyn Fn(usize) -> String| (0..tests.len()).map(|i| format!("\n            | (x: T{i}) => {}", arm(i))).collect::<String>();
    let both = |eq: &str| {
        let rest = if tests.len() > 1 { " | _ => False" } else { "" };
        match tests.len() {
            0 => "    eq _ _ := True\n".to_string(),
            _ => format!("    eq a b := case a of{}\n", of(&|i| format!("(case b of | (y: T{i}) => p{i}.{eq} x y{rest})"))),
        }
    };
    let one = |member: &str, nothing: &str, arm: &dyn Fn(usize) -> String| match tests.len() {
        0 => format!("    {member} _ := {nothing}\n"),
        _ => format!("    {member} a := case a of{}\n", of(arm)),
    };
    let members = match signature {
        "Eq" => both("eq"),
        "Ord" => "    compare _ _ := Equal\n".into(),
        "Hash" => format!("    equality := {{\n    {}    }}\n{}", both("equality.eq"), one("hash", "0", &|i| format!("p{i}.hash x"))),
        "Error" => one("error", "\"\"", &|i| format!("p{i}.error x")),
        _ if ARITHMETIC.iter().any(|(s, _)| *s == signature) => {
            let member = signature.to_lowercase();
            format!("    {member} _{} := ()\n", if signature == "Neg" { "" } else { " _" })
        }
        _ if tests.is_empty() => one("show", "\"\"", &|_| String::new()),
        _ => {
            let inside = of(&|i| format!("shown_by p{i} x place"));
            one("show", "", &|i| format!("p{i}.show x")) + &format!("    inside a place := case a of{inside}\n")
        }
    };
    let text = format!("d := {{\n{members}}}\n");
    let mut parsed = parse(DERIVED_FILE, &text);
    assert!(parsed.diagnostics.is_empty(), "the module of a union has mistakes: {:?}\n{text}", parsed.diagnostics);
    let w = Writer { params: names.to_vec(), types: tests.to_vec(), ..Writer::default() };
    w.rename_item(&mut parsed.file.items[0]);
    match parsed.file.items.remove(0).kind {
        ItemKind::Def(def) => def.body,
        _ => unreachable!("a definition"),
    }
}

fn has_optional(fields: &[Field]) -> bool {
    fields.iter().any(|f| f.optional)
}

/// The functions of the prelude that the text for each signature uses.
pub(crate) const PARTS: &[(&str, &[&str])] = &[
    ("Eq", &["eq_part"]),
    ("Ord", &["compare_part", "compare_places"]),
    ("Hash", &["hash_part", "mix", "summon"]),
    ("Showable", &["shown_part", "shown_by", "in_braces", "in_parentheses"]),
];
