//! Makes one program out of its files: `import`, `use` and `module :> S = …`.
//!
//! Every definition of every file goes to the top of one file, under a name of its own
//! (`geometry~.area`). A name that comes from another file is replaced by that name, so
//! `geo.area` is as direct as a call in the same file. A file is only made into a module value
//! where it is used as one.
//!
//! What a `use` brings in that isn't a definition of a file is defined: `use counter { new }`
//! gives `new := counter.new`.

use crate::ast::*;
use crate::diag::{closest_match, Diagnostic};
use crate::free::{free_names, pun_expr, reads_of_def, reads_of_types};
use crate::lift::*;
use crate::prelude::reads_of_item;
use crate::names::{shown_name, unbound_note, FileNames, Names, IMPLICIT, IMPLICIT_USED, PRELUDE, PRELUDE_TYPES, PRELUDE_VALUES, TOP};
use crate::derive::{expand, DERIVED_FILE};
use crate::span::{FileId, Span};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

/// A file of a program.
#[derive(Debug, Clone)]
pub struct Source {
    pub file: File,
    /// Its path without the directories and the extension: `geometry`.
    pub stem: String,
    /// The paths that it imports, and which files they are.
    pub imports: HashMap<String, usize>,
    /// The modules of `std` that it may use, and which files they are.
    pub std: BTreeMap<String, usize>,
}

impl Source {
    /// A program of one file.
    pub fn alone(file: File) -> Self {
        Self { file, stem: "main".into(), imports: HashMap::new(), std: BTreeMap::new() }
    }
}

pub struct LinkResult {
    pub file: File,
    pub diagnostics: Vec<Diagnostic>,
    /// Some names mean nothing because of an error, so what follows from them says nothing new.
    pub broken: bool,
}

/// The file name that `use "./geometry.milo"` binds, if it can be a name.
pub fn is_name(s: &str) -> bool {
    let mut chars = s.chars();
    let keyword = matches!(
        s,
        "case" | "of" | "with" | "if" | "then" | "else" | "is" | "for" | "in" | "use" | "import" | "implicit" | "deriving" | "except" | "as" | "and"
            | "or" | "not" | "todo"
    );
    !keyword && chars.next().is_some_and(|c| c.is_ascii_lowercase()) && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn as_name(stem: &str) -> String {
    let plain: String = stem.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let plain = plain.trim_matches('_').to_string();
    match plain.chars().next() {
        // A keyword.
        Some(c) if c.is_ascii_lowercase() && !is_name(&plain) => plain + "_file",
        Some(c) if c.is_ascii_lowercase() => plain,
        Some(c) if c.is_ascii_uppercase() => c.to_ascii_lowercase().to_string() + &plain[1..],
        _ => format!("file_{plain}"),
    }
}

/// `sources` has each file after the ones that it imports. The last is the one that is run.
pub fn link(sources: Vec<Source>) -> LinkResult {
    let mut l = Lift::default();
    let Some(root) = sources.last() else { panic!("a program has a file") };
    let (module_attrs, span, several) = (Vec::new(), root.file.span, sources.len() > 1);
    let last = sources.len() - 1;
    let mut file = File { module_attrs, items: Vec::new(), hides_types: false, names_sequence: false, names_try: false, imports: Vec::new(), std: Vec::new(), names: Names::default(), derived: Vec::new(), span };
    for (i, source) in sources.into_iter().enumerate() {
        file.module_attrs.extend(source.file.module_attrs.iter().cloned());
        let ends = |i: &Item| i.attrs.iter().any(|a| a.is("test")) || matches!(&i.kind, ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) if id.name == "main");
        if i == last && source.file.items.iter().any(ends) {
            l.wanted.shows_errors();
        }
        let items = l.file(source, i == last, several);
        file.items.extend(items);
    }
    file.items.append(&mut l.lifted);
    if several {
        drop_unused_std(&mut file.items);
        drop_unread(&mut file.items);
    }
    let (derived, cannot) = expand(&mut file.items, &l.derive_in, DERIVED_FILE);
    derived.iter().for_each(|d| l.wanted.derived(&d.signature));
    file.derived = derived;
    l.diagnostics.extend(cannot);
    l.wanted.operators();
    file.items.splice(0..0, l.wanted.items());
    file.hides_types = l.hides_types || l.wanted.names_types();
    file.names_sequence = l.wanted.names_sequence();
    file.names_try = l.wanted.names_try();
    file.names = l.names;
    let mut diagnostics = l.diagnostics;
    diagnostics.sort_by_key(|d| (d.span.file, d.span.start));
    LinkResult { file, diagnostics, broken: l.broken }
}

/// The items of the prelude, with their names in a program.
pub(crate) fn link_prelude(file: File, derived: FileId) -> Vec<Item> {
    let mut l = Lift::default();
    l.wanted.is_prelude = true;
    let span = file.span;
    let mut items = l.file(Source { file, stem: "prelude".into(), imports: HashMap::new(), std: BTreeMap::new() }, false, false);
    items.append(&mut l.lifted);
    assert!(l.diagnostics.is_empty(), "the prelude has mistakes: {:?}", l.diagnostics);
    let (_, cannot) = expand(&mut items, &l.derive_in, derived);
    assert!(cannot.is_empty(), "the prelude derives what it can't: {cannot:?}");
    // Nothing can read it as a module.
    items.retain(|i| i.span != span);
    items
}

/// `@builtin trim: String -> String` of `std/string.milo` is the runtime's `std.string.trim`.
fn define_builtins(items: &mut Vec<Item>, module: &str) {
    let of = |item: &Item| match &item.kind {
        ItemKind::Decl { name, .. } if item.attrs.iter().any(|a| a.is("builtin")) => {
            let body = Expr { kind: ExprKind::Ident(format!("~std.{module}.{}", name.name)), span: name.span };
            let mut def = definition(name.clone(), body);
            if let ItemKind::Def(def) = &mut def {
                def.op = DefOp::Check;
            }
            Some(Item { attrs: Vec::new(), kind: def, span: item.span })
        }
        _ => None,
    };
    let defs: Vec<Item> = items.iter().filter_map(of).collect();
    items.extend(defs);
}

/// Removes what a program doesn't use of the standard library, as if it weren't there.
fn drop_unused_std(items: &mut Vec<Item>) {
    let is_std = |item: &Item| crate::is_std(item.span.file);
    if !items.iter().any(is_std) {
        return;
    }
    let mut by_name: HashMap<&str, Vec<usize>> = HashMap::new();
    // The implicits of each file, which its other definitions may use.
    let mut implicits: HashMap<FileId, Vec<usize>> = HashMap::new();
    for (i, item) in items.iter().enumerate().filter(|(_, item)| is_std(item)) {
        let value = match &item.kind {
            ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) | ItemKind::Decl { name: id, .. } => Some(id),
            _ => None,
        };
        for id in value.into_iter().chain(declared(item).into_iter().map(|(id, _)| id)) {
            by_name.entry(&id.name).or_default().push(i);
        }
        if item.attrs.iter().any(|a| a.is("implicit")) {
            implicits.entry(item.span.file).or_default().push(i);
        }
    }
    let mut needed: Vec<bool> = items.iter().map(|i| !is_std(i)).collect();
    let mut waiting: Vec<usize> = (0..items.len()).filter(|i| needed[*i]).collect();
    while let Some(i) = waiting.pop() {
        let of_file = if is_std(&items[i]) { implicits.remove(&items[i].span.file) } else { None };
        for name in reads_of_item(&items[i]) {
            waiting_for(&by_name, &name, &mut needed, &mut waiting);
        }
        for i in of_file.into_iter().flatten() {
            if !std::mem::replace(&mut needed[i], true) {
                waiting.push(i);
            }
        }
    }
    let mut needed = needed.into_iter();
    items.retain(|_| needed.next().expect("one for each"));
}

fn waiting_for(by_name: &HashMap<&str, Vec<usize>>, name: &str, needed: &mut [bool], waiting: &mut Vec<usize>) {
    for &i in by_name.get(name.trim_start_matches(TOP)).into_iter().flatten() {
        if !std::mem::replace(&mut needed[i], true) {
            waiting.push(i);
        }
    }
}

/// Removes the module values of files that nothing reads: `use "./geometry.milo"` defines
/// `geometry`, but `geometry.area` doesn't need all of the module.
fn drop_unread(items: &mut Vec<Item>) {
    let of_file = |item: &Item| match &item.kind {
        ItemKind::Def(Def { lhs: DefLhs::Name(id), body: Expr { kind: ExprKind::Ident(to), .. }, .. }) => {
            (is_private(item) && to.ends_with(".~file")).then(|| id.name.clone())
        }
        ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) => id.name.ends_with(".~file").then(|| id.name.clone()),
        _ => None,
    };
    let reads = |item: &Item| -> Vec<String> {
        let found = match &item.kind {
            ItemKind::Def(def) => reads_of_def(def).values,
            ItemKind::Decl { ty, .. } | ItemKind::TypeDef { body: ty, .. } => reads_of_types([ty]).values,
            ItemKind::QuickEnum { variants, .. } => reads_of_types(variants.iter().flat_map(payload)).values,
            ItemKind::CtorHead(decl) => reads_of_types(payload(decl)).values,
            _ => Vec::new(),
        };
        let attrs = item.attrs.iter().filter_map(|a| a.value.as_ref()).flat_map(free_names);
        found.into_iter().chain(attrs).map(|(name, _)| name).collect()
    };
    let mut needed: HashSet<String> = HashSet::new();
    let mut modules: HashMap<String, &Item> = HashMap::new();
    for item in items.iter() {
        if let Some(name) = of_file(item) {
            modules.entry(name).or_insert(item);
        }
    }
    let mut waiting: Vec<String> = items.iter().filter(|i| of_file(i).is_none()).flat_map(reads).collect();
    while let Some(name) = waiting.pop() {
        if let Some(item) = modules.remove(&name) {
            waiting.extend(reads(item));
            needed.insert(name);
        }
    }
    items.retain(|i| of_file(i).is_none_or(|name| needed.contains(&name)));
}

fn payload(decl: &CtorDecl) -> impl Iterator<Item = &TypeExpr> {
    decl.params.iter().filter_map(|p| match p {
        CtorParam::Type(ty) | CtorParam::Named { ty, .. } => Some(ty),
        CtorParam::Untyped(_) => None,
    })
}

/// What a `use` brings into its scope.
#[derive(Default)]
pub(crate) struct Found {
    /// Each with what defines it, unless it is a definition of another file.
    values: Vec<(Ident, Value, Option<Expr>)>,
    types: Vec<(Ident, TypeName)>,
    /// Definitions with names that nobody can write.
    hidden: Vec<(Ident, Expr)>,
    /// The implicits that it activates, which are such definitions too.
    implicits: Vec<(Ident, Expr)>,
}

/// Whether `item` says what the prelude says, like `Option T ::= Some T | None`. Then it is the
/// same type, and not another one that hides it.
fn repeats_prelude(item: &Item) -> bool {
    fn show(ty: &TypeExpr, params: &[TypeParam]) -> String {
        match &ty.kind {
            TypeKind::Named { path, args } if path.len() == 1 => {
                let name = &path[0].name;
                let name = params.iter().position(|p| p.name.name == *name).map_or(name.clone(), |i| i.to_string());
                let args: String = args.iter().map(|a| format!(" {}", show(a, params))).collect();
                if args.is_empty() { name } else { format!("({name}{args})") }
            }
            _ => "?".into(),
        }
    }
    let ItemKind::QuickEnum { name, params, variants } = &item.kind else { return false };
    let variant = |v: &CtorDecl| {
        let payload = v.params.iter().map(|p| match p {
            CtorParam::Type(ty) | CtorParam::Named { ty, .. } => format!(" {}", show(ty, params)),
            CtorParam::Untyped(_) => " ?".into(),
        });
        v.name.name.clone() + &payload.collect::<String>()
    };
    let variants: Vec<String> = variants.iter().map(variant).collect();
    matches!(
        (name.name.as_str(), params.len(), variants.join(" | ").as_str()),
        ("Bool", 0, "True | False")
            | ("Ordering", 0, "Less | Equal | Greater")
            | ("Option", 1, "Some 0 | None")
            | ("List", 1, "Nil | Cons 0 (List 0)")
    )
}

fn private_def(name: &Ident, body: Expr) -> Item {
    let span = name.span;
    Item { attrs: vec![marker("private", span)], kind: definition(name.clone(), body), span }
}

fn definition(name: Ident, body: Expr) -> ItemKind {
    let op_span = name.span;
    ItemKind::Def(Def { lhs: DefLhs::Name(name), implicits: Vec::new(), params: Vec::new(), ret: None, op: DefOp::Infer, op_span, body })
}

impl Found {
    pub fn defs(&self) -> Vec<Item> {
        let values = self.values.iter().filter_map(|(id, _, body)| Some(private_def(id, body.clone()?)));
        self.hidden.iter().map(|(id, body)| private_def(id, body.clone())).chain(values).chain(self.implicit_defs()).collect()
    }

    fn implicit_defs(&self) -> impl Iterator<Item = Item> {
        self.implicits.iter().map(|(id, body)| {
            let mut item = private_def(id, body.clone());
            item.attrs.push(marker("implicit", id.span));
            item
        })
    }
}

/// The names in a scope that somebody chose, unlike those of `use m.*`.
struct Picked<'a> {
    own: &'a HashMap<String, Span>,
    by_use: HashMap<String, Span>,
}

/// Where each name is defined first, types and constructors too.
pub(crate) fn defined<'a>(items: impl Iterator<Item = &'a Item>) -> HashMap<String, Span> {
    let mut found = HashMap::new();
    for item in items {
        let values = match &item.kind {
            ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) | ItemKind::Decl { name: id, .. } => vec![id.clone()],
            ItemKind::Def(Def { lhs: DefLhs::Pat(p), .. }) => crate::bound_idents(p),
            _ => Vec::new(),
        };
        for id in values.iter().chain(declared(item).into_iter().map(|(id, _)| id)) {
            found.entry(id.name.clone()).or_insert(id.span);
        }
    }
    found
}

/// The parent of what a `use` names: the module, if it is known, and the path to it.
type Parent<'a> = (Option<Rc<Module>>, &'a [Ident]);

impl Lift {
    // ---- `use` ---------------------------------------------------------------------------

    /// Puts what a `use` found in the innermost scope, over anything there.
    pub fn insert_all(&mut self, found: Found) {
        let clash = |old: &str, new: &str, name: &str| Some((format!("{old}.{name}"), format!("{new}.{name}")));
        let scope = self.values.last_mut().expect("inside a scope");
        for (id, mut v, body) in found.values {
            if let Some(old) = scope.get(&id.name).filter(|old| old.wild && v.wild) {
                if v.global.is_none() || old.global != v.global || body.is_some() {
                    v.clash = clash(&old.from, &v.from, &id.name);
                }
            }
            scope.insert(id.name, v);
        }
        let scope = self.types.last_mut().expect("inside a scope");
        for (id, mut t) in found.types {
            if let Some(old) = scope.get(&id.name).filter(|old| old.wild && t.wild && old.target != t.target) {
                t.clash = clash(&old.from, &t.from, &id.name);
            }
            scope.insert(id.name, t);
        }
    }

    /// Brings what these name into the innermost scope, where they and the definitions there see
    /// each other in any order. `own` is where those definitions are. Returns the ones to add.
    pub fn bring_in(&mut self, uses: &[UseStmt], own: &HashMap<String, Span>) -> Vec<Item> {
        self.bring_in_with(uses, own, &mut Vec::new())
    }

    /// `later` has definitions that say what they are with names that a `use` may bring in.
    fn bring_in_with(&mut self, uses: &[UseStmt], own: &HashMap<String, Span>, later: &mut Vec<(String, Known)>) -> Vec<Item> {
        let mut defs: Vec<Item> = Vec::new();
        let mut waiting: Vec<&UseStmt> = uses.iter().collect();
        let mut picked = Picked { own, by_use: HashMap::new() };
        while !waiting.is_empty() || !later.is_empty() {
            let before = waiting.len() + later.len();
            later.retain(|(name, known)| {
                let found = match known {
                    Known::Alias(path) => self.module_at(path),
                    Known::Typed(ty) => self.signature(ty, &[format!("{TOP}{}", self.global_name(name))]).map(Rc::new),
                    _ => return false,
                };
                let Some(m) = found else { return true };
                self.values.last_mut().expect("inside a scope").entry(name.clone()).or_default().module = Some(m);
                false
            });
            let ready = |l: &Self, u: &UseStmt| match &u.target {
                UseTarget::FilePath(..) => true,
                UseTarget::Path(p) => l.module_at(p).is_some() || p.len() > 1 && l.module_at(&p[..p.len() - 1]).is_some(),
            };
            let (now, rest): (Vec<&UseStmt>, Vec<&UseStmt>) = waiting.into_iter().partition(|u| ready(self, u));
            waiting = rest;
            for u in now {
                self.bring_in_one(u, &mut defs, &mut picked);
            }
            // The rest are of modules that only the type checker knows.
            if waiting.len() + later.len() == before {
                later.clear();
                for u in std::mem::take(&mut waiting) {
                    self.bring_in_one(u, &mut defs, &mut picked);
                }
            }
        }
        defs
    }

    fn bring_in_one(&mut self, u: &UseStmt, defs: &mut Vec<Item>, picked: &mut Picked) {
        let found = self.find_use(u);
        let clash = |old: &str, new: &str, name: &str| Some((format!("{old}.{name}"), format!("{new}.{name}")));
        let drop_def = |defs: &mut Vec<Item>, name: &str| {
            defs.retain(|d| !matches!(&d.kind, ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) if id.name == name));
        };
        defs.extend(found.hidden.iter().map(|(id, body)| private_def(id, body.clone())));
        defs.extend(found.implicit_defs());
        for (id, mut value, body) in found.values {
            if body.is_some() && self.values.len() == 1 {
                value.global = Some(self.global_name(&id.name));
            }
            let scope = self.values.last_mut().expect("inside a scope");
            match scope.get_mut(&id.name) {
                Some(old) if old.wild && value.wild => {
                    if old.global.is_none() || old.global != value.global || body.is_some() {
                        old.clash = clash(&old.from, &value.from, &id.name);
                        drop_def(defs, &id.name);
                    }
                    continue;
                }
                Some(old) if old.wild => drop_def(defs, &id.name),
                // What is there has been named, which counts for more.
                Some(_) if value.wild => continue,
                Some(_) => {
                    self.twice(&id, picked);
                    continue;
                }
                None => {}
            }
            if !value.wild {
                picked.by_use.insert(id.name.clone(), id.span);
            }
            self.values.last_mut().expect("inside a scope").insert(id.name.clone(), value);
            defs.extend(body.map(|b| private_def(&id, b)));
        }
        for (id, t) in found.types {
            match self.types.last_mut().expect("inside a scope").get_mut(&id.name) {
                Some(old) if old.wild && t.wild => {
                    if old.target != t.target {
                        old.clash = clash(&old.from, &t.from, &id.name);
                    }
                    continue;
                }
                Some(old) if old.wild => {}
                Some(_) if t.wild => continue,
                Some(_) => {
                    self.twice(&id, picked);
                    continue;
                }
                None => {}
            }
            if !t.wild {
                picked.by_use.insert(id.name.clone(), id.span);
            }
            self.types.last_mut().expect("inside a scope").insert(id.name.clone(), t);
        }
    }

    fn twice(&mut self, id: &Ident, picked: &Picked) {
        self.broken = true;
        let d = match (picked.by_use.get(&id.name), picked.own.get(&id.name)) {
            (Some(before), _) => Diagnostic::error("$duplicateDefinition", format!("`{}` is brought in twice", id.name), id.span)
                .with_label("brought in again here")
                .with_secondary(*before, "first brought in here"),
            (None, own) => {
                let d = Diagnostic::error("$duplicateDefinition", format!("this `use` and a definition are both named `{}`", id.name), id.span)
                    .with_label("brought in here");
                own.map_or(d.clone(), |at| d.with_secondary(*at, "defined here"))
            }
        };
        self.diagnostics.push(
            d.with_help(format!("give one of them another name, as in `{} as {}`", id.name, if is_upper(&id.name) { "Other" } else { "other" })),
        );
    }

    /// What `u` brings in, with nothing added to the scope yet.
    pub fn find_use(&mut self, u: &UseStmt) -> Found {
        let mut found = Found::default();
        let (module, path): (Option<Rc<Module>>, Vec<Ident>) = match &u.target {
            UseTarget::FilePath(file, span) => {
                let Some(i) = self.imports.get(file).copied() else {
                    // Reported when the files were loaded.
                    self.broken = true;
                    return found;
                };
                (Some(self.exports[i].clone()), vec![Ident { name: self.stems[i].clone(), span: *span }])
            }
            UseTarget::Path(path) if path.is_empty() => {
                self.broken = true;
                return found;
            }
            UseTarget::Path(path) => {
                if self.value(&path[0].name).is_none() {
                    self.unbound_module(&path[0]);
                    return found;
                }
                // A module that `std` doesn't have.
                if let (Some(m), [_, name, ..]) = (self.module_at(&path[..1]).filter(|m| m.origin == Origin::Std), &path[..]) {
                    if !m.values.contains_key(&name.name) {
                        self.broken = true;
                        self.missing(&m, &path[..1], name, Kind::TypeOrCtor);
                        return found;
                    }
                }
                (self.module_at(path), path.clone())
            }
        };
        if !u.except_implicit {
            self.activate(u, module.as_deref(), &path, &mut found);
        }
        if u.implicit_only {
            return found;
        }
        match &u.clause {
            UseClause::Default => match &u.target {
                UseTarget::Path(_) if path.len() == 1 => {}
                UseTarget::Path(_) => {
                    let last = &path[path.len() - 1];
                    self.pick_itself(u, &module, &path, last, &mut found);
                }
                UseTarget::FilePath(file, span) => {
                    let stem = stem_of(file);
                    if is_name(&stem) {
                        self.pick_itself(u, &module, &path, &Ident { name: stem, span: *span }, &mut found);
                    } else {
                        self.not_a_name(&stem, u, *span);
                    }
                }
            },
            UseClause::Alias(name) => self.pick_itself(u, &module, &path, name, &mut found),
            UseClause::Pick(picks) => {
                for p in picks {
                    match p {
                        UsePick::SelfMod(span) => match &u.target {
                            UseTarget::Path(_) if path.len() == 1 => {}
                            UseTarget::Path(_) => {
                                let name = Ident { span: *span, ..path[path.len() - 1].clone() };
                                self.pick_itself(u, &module, &path, &name, &mut found);
                            }
                            UseTarget::FilePath(file, at) => {
                                let stem = stem_of(file);
                                if is_name(&stem) {
                                    self.pick_itself(u, &module, &path, &Ident { name: stem, span: *span }, &mut found);
                                } else {
                                    self.not_a_name(&stem, u, *at);
                                }
                            }
                        },
                        UsePick::Member { name, alias, .. } => {
                            self.pick((module.clone(), &path), name, alias.as_ref().unwrap_or(name), &mut found);
                        }
                    }
                }
            }
            UseClause::Wildcard { except } => self.pick_all(u, module, &path, except, &mut found),
        }
        let from = shown_target(u);
        found.values.iter_mut().for_each(|(_, v, _)| v.from.clone_from(&from));
        found.types.iter_mut().for_each(|(_, t)| t.from.clone_from(&from));
        found
    }

    /// Finds the implicits that `u` activates.
    fn activate(&mut self, u: &UseStmt, module: Option<&Module>, path: &[Ident], found: &mut Found) {
        let at = path[0].span.merge(path[path.len() - 1].span);
        let Some(m) = module else {
            if u.implicit_only {
                self.diagnostics.push(
                    Diagnostic::error("$unknownMembers", format!("nothing says which implicits `{}` has", shown_target(u)), at)
                        .with_label("this needs a file, a module written out in braces, or a signature"),
                );
                self.broken = true;
            }
            return;
        };
        let prefix = if self.values.len() == 1 { self.prefix.clone() } else { String::new() };
        for (i, (name, global)) in m.implicits.iter().enumerate() {
            let body = match global {
                Some(global) => Expr { kind: ExprKind::Ident(global.clone()), span: at },
                None => pun_expr(&[path, &[Ident { name: name.clone(), span: at }]].concat()),
            };
            let id = Ident { name: join(&prefix, &format!("{IMPLICIT_USED}{}~{i}", u.span.start)), span: at };
            found.implicits.push((id, body));
        }
    }

    /// Binds the module of a `use` (or the last name of its path) to `name`.
    fn pick_itself(&mut self, u: &UseStmt, module: &Option<Rc<Module>>, path: &[Ident], name: &Ident, found: &mut Found) {
        match &u.target {
            UseTarget::FilePath(file, span) => {
                let body = Expr { kind: ExprKind::Import(file.clone()), span: *span };
                found.values.push((name.clone(), Value { module: module.clone(), ..Value::default() }, Some(body)));
            }
            UseTarget::Path(_) if path.len() == 1 => {
                let root = self.value(&path[0].name).cloned().unwrap_or_default();
                // `std` isn't a value.
                let is_std = root.module.as_ref().is_some_and(|m| m.origin == Origin::Std);
                let body = (root.global.is_none() && !is_std).then(|| pun_expr(path));
                found.values.push((name.clone(), Value { wild: false, ..root }, body));
            }
            UseTarget::Path(_) => {
                let (last, parent) = path.split_last().expect("not empty");
                self.pick((self.module_at(parent), parent), last, name, found);
            }
        }
    }

    /// Binds `name` of a module as `local`.
    fn pick(&mut self, (module, path): Parent<'_>, name: &Ident, local: &Ident, found: &mut Found) {
        if is_upper(&name.name) != is_upper(&local.name) {
            let (kind, case) = if is_upper(&name.name) { ("a type or constructor", "an uppercase") } else { ("a value", "a lowercase") };
            self.diagnostics.push(
                Diagnostic::error("$syntaxError", format!("`{}` is {kind}, so its name starts with {case} letter", name.name), local.span)
                    .with_label("this name is for something else"),
            );
            self.broken = true;
            return;
        }
        let closed = module.as_ref().filter(|m| !m.open);
        if is_upper(&name.name) {
            let target = match module.as_ref().and_then(|m| m.types.get(&name.name)) {
                Some((target, false)) if *target != Target::Path(Vec::new()) => target.clone(),
                named => {
                    if let (None | Some((_, true)), Some(m)) = (named, closed) {
                        self.broken = true;
                        return self.missing(&m.clone(), path, name, Kind::TypeOrCtor);
                    }
                    let mut to = self.path_from_anywhere(path, found);
                    to.push(name.name.clone());
                    Target::Path(to)
                }
            };
            found.types.push((local.clone(), TypeName { target: Some(target), ..TypeName::default() }));
            return;
        }
        let value = module.as_ref().and_then(|m| m.values.get(&name.name)).cloned();
        if let (None, Some(m)) = (&value, closed) {
            self.broken = true;
            return self.missing(&m.clone(), path, name, Kind::Ctor);
        }
        let value = Value { wild: false, clash: None, ..value.unwrap_or_default() };
        let body = value.global.is_none().then(|| pun_expr(&[path, std::slice::from_ref(name)].concat()));
        found.values.push((local.clone(), value, body));
    }

    fn pick_all(&mut self, u: &UseStmt, module: Option<Rc<Module>>, path: &[Ident], except: &[Ident], found: &mut Found) {
        let at = path[0].span.merge(path[path.len() - 1].span);
        let Some(m) = module.filter(|m| !m.open) else {
            let shown = shown_target(u);
            self.diagnostics.push(
                Diagnostic::error("$unknownMembers", format!("nothing says which names `{shown}` has"), at)
                    .with_label("`.*` needs a file, a module written out in braces, or a signature")
                    .with_help(format!("list the names that you use, as in `use {shown} {{ first, second }}`, or give the module a signature")),
            );
            self.broken = true;
            return;
        };
        for id in except {
            let known = m.values.contains_key(&id.name) || m.types.get(&id.name).is_some_and(|(_, private)| !private);
            if !known {
                self.missing(&m, path, id, Kind::TypeOrCtor);
            }
        }
        let there = m.values.iter().filter(|(_, v)| !v.optional).map(|(n, _)| n);
        let kept = |n: &&String| !except.iter().any(|id| id.name == **n);
        for name in m.types.iter().filter(|(_, (_, private))| !private).map(|(n, _)| n).chain(there).filter(kept) {
            let id = Ident { name: name.clone(), span: at };
            self.pick((Some(m.clone()), path), &id, &id, found);
        }
        found.values.iter_mut().for_each(|(_, v, _)| v.wild = true);
        found.types.iter_mut().for_each(|(_, t)| t.wild = true);
    }

    /// A path to a module that means the same wherever a type name stands for it.
    fn path_from_anywhere(&mut self, path: &[Ident], found: &mut Found) -> Vec<String> {
        let root = &path[0];
        let start = match self.value(&root.name) {
            Some(Value { global: Some(global), .. }) => format!("{TOP}{global}"),
            _ => {
                // Another local value can have the same name later.
                let name = format!("{}~use", root.name);
                if !found.hidden.iter().any(|(id, _)| id.name == name) {
                    let body = Expr { kind: ExprKind::Ident(root.name.clone()), span: root.span };
                    found.hidden.push((Ident { name: name.clone(), span: root.span }, body));
                }
                name
            }
        };
        std::iter::once(start).chain(path[1..].iter().map(|id| id.name.clone())).collect()
    }

    fn unbound_module(&mut self, root: &Ident) {
        self.broken = true;
        let mut d = Diagnostic::error("$unboundName", format!("unbound name `{}`", root.name), root.span).with_label("not found in this scope");
        let mut names: Vec<&str> = self.values.iter().flat_map(|s| s.keys()).map(String::as_str).collect();
        names.sort_unstable();
        if let Some(note) = unbound_note(&root.name) {
            d = d.with_note(note);
        } else if let Some(best) = closest_match(&root.name, names) {
            d = d.with_suggestion(root.span, best, format!("did you mean `{best}`?"));
        }
        self.diagnostics.push(d);
    }

    fn not_a_name(&mut self, stem: &str, u: &UseStmt, span: Span) {
        self.broken = true;
        let name = as_name(stem);
        let UseTarget::FilePath(file, _) = &u.target else { return };
        let mut d = Diagnostic::error("$invalidModuleName", format!("`{stem}` can't be the name of a module"), span)
            .with_label("a `use` of a file binds it to the file's name");
        if matches!(u.clause, UseClause::Default) {
            let end = Span { start: span.end, ..span };
            d = d.with_suggestion(end, format!(" as {name}"), "give it a name");
        } else {
            d = d.with_help(format!("write `{name} := import \"{file}\"`"));
        }
        self.diagnostics.push(d);
    }

    // ---- Signatures ----------------------------------------------------------------------

    /// What a module with the type `ty` shows. `base` is the path to it, if there is one that means
    /// the same everywhere.
    pub fn signature(&self, ty: &TypeExpr, base: &[String]) -> Option<Module> {
        self.signature_in(ty, base, self.scopes.len(), 0)
    }

    /// `file` says what the names in `ty` mean.
    fn signature_in(&self, ty: &TypeExpr, base: &[String], file: usize, depth: u32) -> Option<Module> {
        let mut out = Module { origin: Origin::Signature, ..Module::default() };
        match &ty.kind {
            TypeKind::Sig(members) => {
                for m in members {
                    let (SigMemberKind::Value { name, ty, .. } | SigMemberKind::TypeMember { name, ty, .. }) = &m.kind;
                    let optional = matches!(m.kind, SigMemberKind::Value { optional: true, .. });
                    let path = if base.is_empty() { Vec::new() } else { [base, std::slice::from_ref(&name.name)].concat() };
                    if is_upper(&name.name) {
                        out.types.insert(name.name.clone(), (Target::Path(path), false));
                        if let SigMemberKind::TypeMember { params, ty, .. } = &m.kind {
                            let value = only_value(ty).filter(|_| params.is_empty());
                            out.constants.extend(value.map(|v| (name.name.clone(), v)));
                        }
                    } else {
                        if m.attrs.iter().any(|a| a.is("implicit")) {
                            out.implicits.push((name.name.clone(), None));
                        }
                        let module = self.signature_in(ty, &path, file, depth + 1).map(Rc::new);
                        out.values.insert(name.name.clone(), Value { optional, module, ..Value::default() });
                    }
                }
                Some(out)
            }
            TypeKind::Inter(parts) => {
                for p in parts {
                    let part = self.signature_in(p, base, file, depth + 1)?;
                    out.types.extend(part.types);
                    out.values.extend(part.values);
                    out.constants.extend(part.constants);
                    out.implicits.extend(part.implicits);
                }
                Some(out)
            }
            // A type that contains itself has no end.
            TypeKind::Named { path, .. } if depth < 32 => {
                let done = self.scopes.get(file);
                let (last, inner) = path.split_last()?;
                let target = match inner {
                    [] => {
                        let known = done.map_or_else(|| self.type_name(&last.name), |(types, _)| types.get(&last.name))?;
                        known.target.clone().unwrap_or_else(|| Target::Name(last.name.clone()))
                    }
                    [root, rest @ ..] => {
                        let root = done.map_or_else(|| self.value(&root.name), |(_, values)| values.get(&root.name))?;
                        let mut module = root.module.clone()?;
                        for id in rest {
                            let next = module.values.get(&id.name)?.module.clone()?;
                            module = next;
                        }
                        module.types.get(&last.name)?.0.clone()
                    }
                };
                let Target::Name(name) = target else { return None };
                let (file, body) = self.aliases.get(&name)?;
                self.signature_in(body, base, *file, depth + 1)
            }
            _ => None,
        }
    }

    // ---- Files ---------------------------------------------------------------------------

    /// What a definition at the top of the file is called in the whole program.
    fn global_name(&self, name: &str) -> String {
        // Other files mean the prelude's `show`, whatever the file that is run calls `show`.
        let hides = || PRELUDE_TYPES.contains(&name) || self.several && PRELUDE_VALUES.contains(&name);
        if self.repeated.contains(name) || self.wanted.is_prelude && is_upper(name) {
            name.to_string()
        } else if self.is_imported() || hides() { 
            join(&self.stem, name)
        } else {
            name.to_string()
        }
    }

    /// `geometry~`, or `geometry~2` for another file with that name.
    fn unique_stem(&mut self, stem: &str) -> String {
        let same = |n: usize| if n == 1 { format!("{stem}~") } else { format!("{stem}~{n}") };
        (1..).map(same).find(|name| !self.stems.contains(name)).expect("there are more numbers than files")
    }

    /// Links a file, after the ones it imports. Returns its items with their new names.
    fn file(&mut self, source: Source, is_root: bool, several: bool) -> Vec<Item> {
        let Source { file, stem, imports, std } = source;
        let index = self.exports.len();
        let source_stem = stem.clone();
        self.file = file.span.file;
        self.imports = imports;
        let modules = std.into_iter().map(|(name, i)| (name, self.file_as_value(i))).collect();
        self.std = Value { module: Some(Rc::new(Module { origin: Origin::Std, values: modules, ..Module::default() })), ..Value::default() };
        let stem = if self.wanted.is_prelude { PRELUDE.to_string() } else { self.unique_stem(&as_name(&stem)) };
        self.stem = stem.clone();
        self.several = several;
        self.prefix = if is_root { String::new() } else { stem.clone() };
        self.stems.push(stem.clone());
        if several {
            self.names.stems.push(stem.clone());
        }

        let mut items = file.items;
        if !is_root {
            // Only the file that is run is tested.
            let test = |a: &Attr| ["expect", "expect_type", "test"].iter().any(|n| a.is(n));
            items.iter_mut().for_each(|i| i.attrs.retain(|a| !test(a)));
        }
        if crate::is_std(self.file) {
            define_builtins(&mut items, &as_name(&source_stem));
        }
        self.reject_duplicates(items.iter());
        self.repeated = items.iter().filter(|i| repeats_prelude(i)).flat_map(declared).map(|(id, _)| id.name.clone()).collect();

        // The types and values that it defines.
        // Another file means the prelude's `show`, whatever this one calls `show`.
        let mut exports = Module { origin: Origin::File(index), ..Module::default() };
        for item in &items {
            for (id, _) in declared(item) {
                let global = self.global_name(&id.name);
                self.used.insert(global.clone());
                if is_private(item) {
                    self.names.private.insert(global.clone());
                }
                exports.types.entry(id.name.clone()).or_insert((Target::Name(global), is_private(item)));
            }
            self.name_types(item, &stem, &mut exports);
        }
        let own_types = exports.types.iter().map(|(n, (t, _))| (n.clone(), TypeName { target: Some(t.clone()), ..TypeName::default() }));
        self.types = vec![own_types.collect()];
        for item in &items {
            if let ItemKind::TypeDef { name, body, .. } = &item.kind {
                if let Some((Target::Name(global), _)) = exports.types.get(&name.name) {
                    self.aliases.insert(global.clone(), (index, body.clone()));
                }
            }
        }
        let mut scope: HashMap<String, Value> = HashMap::new();
        let mut declarations: HashMap<String, TypeExpr> = HashMap::new();
        let mut public: Vec<Ident> = Vec::new();
        for item in &items {
            let names = match &item.kind {
                ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) => vec![id.clone()],
                ItemKind::Def(Def { lhs: DefLhs::Pat(p), .. }) => crate::bound_idents(p),
                ItemKind::Decl { name, ty } => {
                    declarations.insert(name.name.clone(), ty.clone());
                    vec![name.clone()]
                }
                _ => continue,
            };
            for id in names {
                if is_private(item) {
                    exports.hidden.insert(id.name.clone(), id.span);
                } else if !public.iter().any(|p| p.name == id.name) {
                    public.push(id.clone());
                }
                scope.insert(id.name.clone(), Value { global: Some(self.global_name(&id.name)), ..Value::default() });
            }
        }
        // A declaration and its definition are one: `@private` on either counts.
        public.retain(|id| !exports.hidden.contains_key(&id.name));
        for item in items.iter().filter(|i| is_private(i)) {
            for (id, _) in declared(item) {
                exports.hidden.entry(id.name.clone()).or_insert(id.span);
            }
        }
        let private: Vec<String> = exports.hidden.keys().map(|n| self.global_name(n)).collect();
        self.names.private.extend(private);
        if is_root && several {
            // Nothing can import it.
            self.names.private.extend(scope.values().filter_map(|v| v.global.clone()));
            self.names.private.extend(exports.types.values().filter_map(|(t, _)| if let Target::Name(n) = t { Some(n.clone()) } else { None }));
        }
        self.values = vec![scope];

        for item in &items {
            let Some(name) = implicit_name(item) else { continue };
            let known = !exports.hidden.contains_key(&name) && !is_private(item);
            if known && !exports.implicits.iter().any(|(n, _)| *n == name) {
                let global = if name.contains(IMPLICIT) { join(&self.prefix, &name) } else { self.global_name(&name) };
                exports.implicits.push((name, Some(global)));
            }
        }

        // What is known about its modules, and what it uses.
        let mut later = Vec::new();
        for item in &items {
            let ItemKind::Def(def) = &item.kind else { continue };
            let DefLhs::Name(id) = &def.lhs else { continue };
            let name = self.global_name(&id.name);
            let path = join(&self.prefix, &id.name);
            match self.known(def, declarations.get(&id.name), &path, &[format!("{TOP}{name}")]) {
                Known::Module(m) => self.values[0].get_mut(&id.name).expect("defined").module = Some(m),
                Known::Unknown => {}
                known => later.push((id.name.clone(), known)),
            }
        }
        let uses: Vec<UseStmt> = items.iter().filter_map(|i| if let ItemKind::Use(u) = &i.kind { Some(u.clone()) } else { None }).collect();
        let mut all = self.bring_in_with(&uses, &defined(items.iter()), &mut later);
        let mut base = None;
        for item in items {
            match item.kind {
                ItemKind::Use(_) => {}
                ItemKind::ModuleDef { .. } => match &base {
                    None => base = Some(item),
                    Some(Item { span: before, .. }) => self.diagnostics.push(
                        Diagnostic::error("$duplicateDefinition", "a file has one `module`", item.span)
                            .with_label("defined again here")
                            .with_secondary(*before, "first defined here"),
                    ),
                },
                _ => all.push(item),
            }
        }
        if let Some(base) = base {
            self.base(base, &mut all, &mut exports, &mut public);
        }

        for id in &public {
            let value = &self.values[0][&id.name];
            exports.values.insert(id.name.clone(), Value { wild: false, ..value.clone() });
        }
        self.name_constants(all.iter());
        // Its own names need no other form.
        all.iter_mut().for_each(|item| self.top_item(item));
        self.name_file(&stem);
        if !is_root {
            all.push(self.as_value(&stem, &public, &exports, file.span));
        }
        self.scopes.push((std::mem::take(&mut self.types[0]), std::mem::take(&mut self.values[0])));
        self.exports.push(Rc::new(exports));
        all
    }

    /// `module :> S = e`: the names of `e` (or of `S`) are the file's too.
    fn base(&mut self, item: Item, all: &mut Vec<Item>, exports: &mut Module, public: &mut Vec<Ident>) {
        let ItemKind::ModuleDef { op, ascription, value } = item.kind else { return };
        let name = "~module".to_string();
        let global = self.global_name(&name);
        let at = ascription.as_ref().map_or(value.span, |(_, ty)| ty.span);
        let id = Ident { name: name.clone(), span: at };
        let op_span = Span { end: item.span.start + "module".len() as u32, ..item.span };
        let def = Def { lhs: DefLhs::Name(id), implicits: Vec::new(), params: Vec::new(), ret: ascription, op, op_span, body: value };
        let module = match self.known(&def, None, &global, &[format!("{TOP}{global}")]) {
            Known::Module(m) => Some(m),
            Known::Alias(path) => self.module_at(&path),
            Known::Typed(_) | Known::Unknown => None,
        };
        let Some(module) = module.filter(|m| !m.open) else {
            let d = Diagnostic::error("$unknownMembers", "nothing says which names this `module` has", at);
            self.diagnostics.push(match &def.ret {
                Some(_) => d.with_label("not a signature that is written out").with_help("name the members in a signature: `{ first: Int; … }`"),
                None => d.with_label("its type isn't known here").with_help("say what it is, as in `module: S = …`"),
            });
            self.broken = true;
            return;
        };
        self.values[0].insert(name.clone(), Value { global: Some(global), module: Some(module.clone()), ..Value::default() });
        for (n, (target, _)) in module.types.iter().filter(|(_, (_, private))| !private) {
            if exports.types.contains_key(n) {
                self.own_and_base(n, all, at);
                continue;
            }
            self.types[0].insert(n.clone(), TypeName { target: Some(target.clone()), ..TypeName::default() });
            exports.types.insert(n.clone(), (target.clone(), false));
        }
        let mut defs = Vec::new();
        for (n, v) in &module.values {
            if public.iter().any(|id| id.name == *n) || exports.hidden.contains_key(n) {
                self.own_and_base(n, all, at);
                continue;
            }
            let id = Ident { name: n.clone(), span: at };
            public.push(id.clone());
            let mut v = Value { wild: false, ..v.clone() };
            if v.global.is_none() {
                v.global = Some(self.global_name(n));
                defs.push(Item { attrs: Vec::new(), ..private_def(&id, pun_expr(&[Ident { name: name.clone(), span: at }, id.clone()])) });
            }
            if module.implicits.iter().any(|(i, _)| i == n) {
                exports.implicits.push((n.clone(), v.global.clone()));
            }
            self.values[0].insert(n.clone(), v);
        }
        // Those without a name are nobody's value.
        let unnamed = module.implicits.iter().filter(|(n, global)| global.is_some() && !module.values.contains_key(n));
        exports.implicits.extend(unnamed.cloned());
        all.push(Item { attrs: item.attrs, kind: ItemKind::Def(def), span: item.span });
        all.extend(defs);
    }

    fn own_and_base(&mut self, name: &str, all: &[Item], base: Span) {
        let own = defined(all.iter()).get(name).copied();
        let mut d = Diagnostic::error("$duplicateDefinition", format!("`module` already defines `{name}`"), own.unwrap_or(base));
        d = d.with_label("defined again here").with_help("give it another name, or leave it out of `module`");
        if own.is_some() {
            d = d.with_secondary(base, format!("this has `{name}`"));
        }
        self.diagnostics.push(d);
    }

    /// Another file, as what a name stands for.
    fn file_as_value(&self, i: usize) -> Value {
        Value { global: Some(file_value(&self.stems[i])), module: Some(self.exports[i].clone()), ..Value::default() }
    }

    /// The file as a module value.
    fn as_value(&mut self, stem: &str, public: &[Ident], exports: &Module, span: Span) -> Item {
        let mut members = Vec::new();
        for (name, (target, _)) in exports.types.iter().filter(|(_, (_, private))| !private) {
            let id = Ident { name: name.clone(), span };
            let global = match target {
                Target::Name(global) => global.clone(),
                Target::Path(path) => {
                    let alias = self.unique(&join(stem, name));
                    let path = path.iter().map(|n| Ident { name: n.clone(), span }).collect();
                    let body = TypeExpr { kind: TypeKind::Named { path, args: Vec::new() }, span };
                    let name = Ident { name: alias.clone(), span };
                    self.lifted.push(Item { attrs: Vec::new(), kind: ItemKind::TypeDef { name, params: Vec::new(), body }, span });
                    alias
                }
            };
            let is_ctor = self.ctor_names.contains(&global);
            if !is_ctor || self.type_names.contains(&global) {
                members.push(ModuleMember::Type { name: id.clone(), global: global.clone(), ctor: false, private: false });
            }
            if is_ctor {
                members.push(ModuleMember::Type { name: id, global, ctor: true, private: false });
            }
        }
        for id in public {
            let global = exports.values[&id.name].global.clone().expect("defined at the top");
            let body = Expr { kind: ExprKind::Ident(global), span: id.span };
            members.push(ModuleMember::Item(Item { attrs: Vec::new(), kind: definition(id.clone(), body), span: id.span }));
        }
        let name = Ident { name: file_value(stem), span };
        let body = Expr { kind: ExprKind::Module { members }, span };
        Item { attrs: Vec::new(), kind: definition(name, body), span }
    }

    /// Finds how this file writes the names of the others, for messages.
    fn name_file(&mut self, stem: &str) {
        let mut written: BTreeMap<String, String> = BTreeMap::new();
        // The most direct way to it, then the shortest.
        let order = |local: &str| (local.split('.').count(), local.len(), local.to_string());
        let mut add = |name: &str, local: &str| {
            if written.get(name).is_none_or(|old| order(local) < order(old)) {
                written.insert(name.to_string(), local.to_string());
            }
        };
        if self.several {
            add(stem, "");
        }
        if let Some(m) = &self.std.module {
            self.name_module(m, "std", 0, &mut add);
        }
        for (local, v) in &self.values[0] {
            if let Some(global) = v.global.as_deref().filter(|g| *g != local && !local.starts_with('~')) {
                add(global, local);
            }
            if let Some(m) = &v.module {
                self.name_module(m, local, 0, &mut add);
            }
        }
        for (local, t) in &self.types[0] {
            match &t.target {
                Some(Target::Name(global)) if global != local => add(global, local),
                Some(Target::Path(path)) => add(path.join(".").trim_start_matches(TOP), local),
                _ => {}
            }
        }
        self.names.files.insert(self.file, FileNames { prefix: self.prefix.clone(), written });
    }

    /// The names of the files that a module leads to.
    fn name_module(&self, m: &Module, local: &str, depth: u32, add: &mut dyn FnMut(&str, &str)) {
        match m.origin {
            Origin::File(i) => add(&self.stems[i], local),
            Origin::Std => {}
            Origin::Literal | Origin::Signature => return,
        }
        if depth < 8 {
            for (name, v) in &m.values {
                if let Some(inner) = &v.module {
                    self.name_module(inner, &format!("{local}.{name}"), depth + 1, add);
                }
            }
        }
    }
}

/// `./lib/geometry.milo` as `geometry`.
pub fn stem_of(path: &str) -> String {
    let file = path.rsplit('/').next().unwrap_or(path);
    file.strip_suffix(".milo").unwrap_or(file).to_string()
}

/// What a `use` is of, as it is written.
fn shown_target(u: &UseStmt) -> String {
    match &u.target {
        UseTarget::Path(p) => p.iter().map(|id| shown_name(&id.name)).collect::<Vec<_>>().join("."),
        UseTarget::FilePath(file, _) => stem_of(file),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse;

    /// Links files that each come after the ones they import.
    fn linked(files: &[(&str, &str)]) -> LinkResult {
        let sources = files.iter().enumerate().map(|(i, (stem, src))| {
            let parsed = parse(FileId(i as u32), src);
            assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
            let find = |path: &str| files.iter().position(|(s, _)| *s == stem_of(path));
            let imports = parsed.file.imports.iter().filter_map(|(p, _)| Some((p.clone(), find(p)?))).collect();
            Source { file: parsed.file, stem: stem.to_string(), imports, std: BTreeMap::new() }
        });
        let mut result = link(sources.collect());
        result.file.items.retain(|i| !crate::is_prelude(i.span.file));
        result
    }

    /// The names at the top of the linked file.
    fn names(files: &[(&str, &str)]) -> Vec<String> {
        let result = linked(files);
        assert!(result.diagnostics.is_empty(), "{:?}", result.diagnostics);
        let mut names: Vec<String> = defined(result.file.items.iter()).into_keys().collect();
        names.sort_unstable();
        names
    }

    #[test]
    fn definitions_get_the_name_of_their_file() {
        assert_eq!(names(&[("main", "x := 1\nT ::= A")]), ["A", "T", "x"]);
        let two = [("geo", "x := 1\nT ::= A"), ("main", "use \"./geo.milo\"\nx := geo.x")];
        assert_eq!(names(&two), ["geo~.A", "geo~.T", "geo~.x", "x"]);
        // The other file's `show` is the prelude's.
        assert_eq!(names(&[("a", ""), ("main", "use \"./a.milo\"\nshow x := x")]), ["main~.show"]);
        assert_eq!(names(&[("main", "show x := x")]), ["show"]);
    }

    #[test]
    fn a_type_can_hide_one_of_the_prelude() {
        for src in ["Range :: { start: Int }", "Ordering ::= Less | Greater", "Option T ::= None | Some T", "Option T ::= Some Int | None"] {
            let found = names(&[("main", src)]);
            assert!(found.iter().all(|n| n.starts_with("main~.")), "{found:?}");
        }
        // What the prelude says already is the same type.
        for src in ["Ordering ::= Less | Equal | Greater", "Option A ::= Some A | None", "List T ::= Nil | Cons T (List T)", "Bool ::= True | False"] {
            let found = names(&[("a", src), ("main", "use \"./a.milo\"")]);
            assert!(found.iter().all(|n| !n.contains('~')), "{found:?}");
        }
    }

    #[test]
    fn a_file_is_a_value_only_where_it_is_used_as_one() {
        let main = |src| names(&[("geo", "x := 1"), ("main", src)]);
        assert_eq!(main("use \"./geo.milo\"\ny := geo.x"), ["geo~.x", "y"]);
        assert_eq!(main("use \"./geo.milo\"\ny := geo"), ["geo", "geo~.x", "geo~.~file", "y"]);
        assert_eq!(main("y := import \"./geo.milo\""), ["geo~.x", "geo~.~file", "y"]);
    }

    #[test]
    fn a_use_of_a_value_defines_what_it_picks() {
        let src = "m: { T: Type; a: T } = { T :: Int; a = 1 }\nuse m { a as b, T }\nx: T = b";
        assert_eq!(names(&[("main", src)]), ["b", "m", "m.T", "x"]);
    }

    #[test]
    fn file_names_become_names() {
        for (stem, name) in [("geo", "geo"), ("my-file", "my_file"), ("2d", "file_2d"), ("Shape", "shape"), ("case", "case_file"), ("é", "file_")] {
            assert_eq!(as_name(stem), name);
            assert!(is_name(&as_name(stem)), "{name}");
        }
        assert_eq!(stem_of("../lib/geo.milo"), "geo");
        assert!(!is_name("my-file") && !is_name("of") && !is_name("Geo") && !is_name(""));
    }
}
