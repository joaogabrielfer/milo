//! Gives every name of a program one meaning, so that nothing after this has scopes of types or
//! of files.
//!
//! - **Types and constructors that modules declare move to the top.** `geo := { Shape ::= Circle
//!   Float | Dot; … }` becomes the item `geo.Shape ::= geo.Circle Float | geo.Dot`, and every
//!   `Shape` that means it is renamed. The literal keeps a `ModuleMember::Type` for each, since
//!   they are still its members.
//! - **What other files define is renamed after its file,** and `use` and `import` are replaced
//!   by what they mean (`link.rs`).
//!
//! `geo.Shape` from outside is resolved here too when `geo` is plainly a module literal. Other
//! paths (`counter.Counter`, where `counter` is sealed) take the type checker.

use crate::ast::*;
use crate::diag::Diagnostic;
use crate::free::{bound_names, pun_expr};
use crate::link::defined;
use crate::names::{shown_name, Names, DERIVE, IMPLICIT, IMPLICIT_FROM, PRELUDE_TYPES, PRELUDE_VALUES, TOP, UNBOUND};
use crate::prelude::{prelude_value, Wanted, PRIMITIVE_PARTS};
use crate::span::{FileId, Span};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

/// What a type or constructor name stands for.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Target {
    /// A name of the whole program.
    Name(String),
    /// A type that only the type checker can find: `counter.Counter`. Empty for one in a module
    /// that has no name at the top of a file.
    Path(Vec<String>),
}

/// What two wildcards bring in under one name, as `first.name` and `second.name`.
type Clash = (String, String);

#[derive(Clone, Default)]
pub(crate) struct TypeName {
    /// `None` keeps the name as it is: a type parameter, or a member of a signature.
    pub target: Option<Target>,
    pub clash: Option<Clash>,
    /// It comes from a `use m.*`.
    pub wild: bool,
    /// The `m` of the `use` that it comes from.
    pub from: String,
}

#[derive(Clone, Default)]
pub(crate) struct Value {
    /// An optional field, which may not be there.
    pub optional: bool,
    /// The name in the whole program, for the ones at the top of a file.
    pub global: Option<String>,
    /// The module that it is known to be.
    pub module: Option<Rc<Module>>,
    pub clash: Option<Clash>,
    pub wild: bool,
    pub from: String,
    /// An implicit parameter, which can have an uppercase name (`S`).
    pub implicit: bool,
}

/// Where the names of a module come from, which says how much is known about them.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Origin {
    /// Nothing else is in it.
    File(usize),
    /// `std`, with the modules that a file names.
    Std,
    #[default]
    Literal,
    /// The signature that it is checked with.
    Signature,
}

/// What a module has, as far as the text says.
#[derive(Default)]
pub(crate) struct Module {
    pub origin: Origin,
    /// Its types and constructors, and whether each is private.
    pub types: BTreeMap<String, (Target, bool)>,
    /// The values that others can read.
    pub values: BTreeMap<String, Value>,
    /// The modules in it that only it can read.
    pub private: HashMap<String, Rc<Module>>,
    /// Where its private names are defined.
    pub hidden: HashMap<String, Span>,
    /// The implicits that `use` activates, each with its name in the whole program if it is at
    /// the top of a file.
    pub implicits: Vec<(String, Option<String>)>,
    /// The constants that its signature says: `LIMIT :: 10`.
    pub constants: BTreeMap<String, ExprKind>,
    /// It copies another module, so it has more than this.
    pub open: bool,
}

impl Module {
    /// It has nothing but what is known.
    fn is_closed_file(&self) -> bool {
        matches!(self.origin, Origin::File(_) | Origin::Std)
    }
}

#[derive(Default)]
pub(crate) struct Lift {
    pub lifted: Vec<Item>,
    /// Names that are taken in the whole program.
    pub used: HashSet<String>,
    /// What a type name means, innermost scope last. The first is the file's.
    pub types: Vec<HashMap<String, TypeName>>,
    /// The same for values.
    pub values: Vec<HashMap<String, Value>>,
    /// The module that the next literal is, if it is known already. Its types have their names.
    pub literal: Option<Rc<Module>>,
    /// Inside a function (or a loop), which can run more than once.
    repeats: bool,
    /// The function whose clauses are being walked, and its implicit parameters. Only the first
    /// clause has to write them.
    clauses: Option<(String, Vec<(String, Value)>)>,
    /// See `File::hides_types`.
    pub hides_types: bool,
    pub diagnostics: Vec<Diagnostic>,
    /// See `LinkResult::broken`.
    pub broken: bool,
    pub names: Names,
    /// The types and the constructors among the names of the program.
    pub type_names: HashSet<String>,
    pub ctor_names: HashSet<String>,

    /// What the program needs of the prelude.
    pub wanted: Wanted,
    /// How many `derive`s there have been, and the items at the top of a file that have some.
    derives: usize,
    pub derive_in: HashSet<Span>,

    // ---- The file being linked ---------------------------------------------------------
    pub file: FileId,
    /// What its names start with (`geometry~`). Empty for the file that is run.
    pub prefix: String,
    /// The same, for the names of any file that hide one of the prelude.
    pub stem: String,
    pub several: bool,
    /// The types and constructors that the file defines just like the prelude does.
    pub repeated: HashSet<String>,
    /// The files that its import paths lead to.
    pub imports: HashMap<String, usize>,
    /// What `std` is, for a file that has nothing else with that name.
    pub std: Value,

    // ---- The files before it -----------------------------------------------------------
    pub exports: Vec<Rc<Module>>,
    /// What the names of each file start with.
    pub stems: Vec<String>,
    pub scopes: Vec<(HashMap<String, TypeName>, HashMap<String, Value>)>,
    /// Each `::` type at the top of a file: the file, and what it stands for.
    pub aliases: HashMap<String, (usize, TypeExpr)>,
    /// What each constant is as a value: `MAX :: 1024` is a type with one value.
    constants: HashMap<String, ExprKind>,
}

/// The only value of a type that is written as that value.
pub(crate) fn only_value(ty: &TypeExpr) -> Option<ExprKind> {
    Some(match &ty.kind {
        TypeKind::IntLit(n) => ExprKind::Int(*n),
        TypeKind::FloatLit(x) => ExprKind::Float(*x),
        TypeKind::StringLit(s) => ExprKind::String(vec![StrPart::Text(s.clone())]),
        TypeKind::Atom(a) => ExprKind::Atom(a.clone()),
        TypeKind::Unit => ExprKind::Unit,
        _ => return None,
    })
}

/// The types and constructors that an item declares. The flag is for constructors.
pub(crate) fn declared(item: &Item) -> Vec<(&Ident, bool)> {
    match &item.kind {
        ItemKind::TypeDef { name, .. } => vec![(name, false)],
        ItemKind::QuickEnum { name, variants, .. } => {
            [(name, false)].into_iter().chain(variants.iter().map(|v| (&v.name, true))).collect()
        }
        ItemKind::CtorHead(decl) => vec![(&decl.name, true)],
        _ => Vec::new(),
    }
}

pub(crate) fn is_private(item: &Item) -> bool {
    item.attrs.iter().any(|a| a.is("private"))
}

pub(crate) fn is_upper(name: &str) -> bool {
    name.starts_with(char::is_uppercase)
}

pub(crate) fn join(path: &str, name: &str) -> String {
    if path.is_empty() { name.to_string() } else { format!("{path}.{name}") }
}

/// What an uppercase name should be, where it is.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    Type,
    Ctor,
    TypeOrCtor,
}

/// What a definition says about the module that it defines.
pub(crate) enum Known {
    Module(Rc<Module>),
    /// It is another name for what this path leads to.
    Alias(Vec<Ident>),
    /// It has this type, which doesn't say what it is yet.
    Typed(TypeExpr),
    Unknown,
}

/// The names a condition binds where it holds, and where it doesn't.
type CondNames = (Vec<String>, Vec<String>);

/// Whether `for` loops over something that is visibly a list, a range or a string.
fn is_plain_source(e: &Expr) -> bool {
    match &e.kind {
        ExprKind::Paren(e) => is_plain_source(e),
        ExprKind::List { .. } | ExprKind::Range { .. } | ExprKind::String(_) => true,
        _ => false,
    }
}

impl Lift {
    /// Whether this is a file that another one loads.
    pub fn is_imported(&self) -> bool {
        !self.prefix.is_empty()
    }

    // ---- What modules declare ------------------------------------------------------------

    /// What is known about the value of `def`. `path` is its name, and `base` how a type in it
    /// is found from anywhere, if it can be.
    pub fn known(&mut self, def: &Def, declared: Option<&TypeExpr>, path: &str, base: &[String]) -> Known {
        if def.is_function() {
            return Known::Unknown;
        }
        // A signature decides what the outside sees.
        let mut body = &def.body;
        while let ExprKind::Paren(inner) = &body.kind {
            body = inner;
        }
        if let Some(ty) = def.ret.as_ref().map(|(_, ty)| ty).or(declared) {
            let Some(mut m) = self.signature(ty, base) else { return Known::Typed(ty.clone()) };
            if let ExprKind::Module { members } = &body.kind {
                let own = members.iter().filter_map(|m| if let ModuleMember::Item(item) = m { implicit_name(item) } else { None });
                for name in own {
                    if m.values.contains_key(&name) && !m.implicits.iter().any(|(n, _)| *n == name) {
                        m.implicits.push((name, None));
                    }
                }
            }
            return Known::Module(Rc::new(m));
        }
        match &body.kind {
            ExprKind::Module { members } => Known::Module(Rc::new(self.declare(members, path))),
            ExprKind::Import(file) => {
                self.imports.get(file).map_or(Known::Unknown, |i| Known::Module(self.exports[*i].clone()))
            }
            _ => value_path(body).map_or(Known::Unknown, Known::Alias),
        }
    }

    /// The values an item defines, and which modules they are.
    fn values_of(&mut self, item: &Item, path: &str) -> Vec<(String, Value)> {
        let ItemKind::Def(def) = &item.kind else { return Vec::new() };
        match &def.lhs {
            DefLhs::Name(id) => {
                let module = match self.known(def, None, &join(path, &id.name), &[]) {
                    Known::Module(m) => Some(m),
                    Known::Alias(to) => self.module_at(&to),
                    Known::Typed(_) | Known::Unknown => None,
                };
                vec![(id.name.clone(), Value { module, ..Value::default() })]
            }
            DefLhs::Pat(p) => bound_names(p).into_iter().map(|n| (n, Value::default())).collect(),
        }
    }

    /// Names everything that a literal declares, and the literals in it.
    fn declare(&mut self, members: &[ModuleMember], path: &str) -> Module {
        let mut module = Module::default();
        for m in members {
            match m {
                ModuleMember::Spread(..) => module.open = true,
                ModuleMember::Pun { name, .. } => drop(module.values.insert(name.name.clone(), Value::default())),
                ModuleMember::Type { .. } => {}
                ModuleMember::Item(item) => {
                    if let Some(name) = implicit_name(item).filter(|_| !is_private(item)) {
                        module.implicits.push((name, None));
                    }
                    self.name_types(item, if path.is_empty() { "module" } else { path }, &mut module);
                    for (name, value) in self.values_of(item, path) {
                        if is_private(item) {
                            module.hidden.insert(name.clone(), item.span);
                            module.private.extend(value.module.map(|m| (name, m)));
                        } else {
                            module.values.insert(name, value);
                        }
                    }
                }
            }
        }
        module
    }

    /// A name that nothing else in the program has.
    pub fn unique(&mut self, base: &str) -> String {
        let mut name = base.to_string();
        let mut n = 2;
        while !self.used.insert(name.clone()) {
            name = format!("{base}~{n}");
            n += 1;
        }
        name
    }

    pub fn name_types(&mut self, item: &Item, path: &str, module: &mut Module) {
        for (id, ctor) in declared(item) {
            let known = if ctor { &mut self.ctor_names } else { &mut self.type_names };
            // `Ticket ::= Ticket Int` has a type and a constructor with one name.
            if let Some((Target::Name(name), _)) = module.types.get(&id.name) {
                known.insert(name.clone());
                continue;
            }
            let mut base = join(path, &id.name);
            if is_private(item) {
                base.push_str("~private");
                module.hidden.entry(id.name.clone()).or_insert(id.span);
            }
            let name = self.unique(&base);
            let known = if ctor { &mut self.ctor_names } else { &mut self.type_names };
            known.insert(name.clone());
            module.types.insert(id.name.clone(), (Target::Name(name), is_private(item)));
        }
        let ItemKind::TypeDef { name, params, body } = &item.kind else { return };
        let Some((Target::Name(global), _)) = module.types.get(&name.name) else { return };
        if let Some(value) = only_value(body).filter(|_| params.is_empty()) {
            self.constants.insert(global.clone(), value);
        }
    }

    /// Finds the constants among `items` that are other names for one: `PORT :: config.PORT`. The
    /// names that they use are in scope.
    pub fn name_constants<'a>(&mut self, items: impl Iterator<Item = &'a Item>) {
        let alias = |item: &'a Item| match &item.kind {
            ItemKind::TypeDef { name, params, body: TypeExpr { kind: TypeKind::Named { path, args }, .. } } if params.is_empty() && args.is_empty() => {
                Some((name, path))
            }
            _ => None,
        };
        let mut waiting: Vec<_> = items.filter_map(alias).collect();
        // One can be another name for one that comes later.
        loop {
            let before = waiting.len();
            waiting.retain(|(name, path)| {
                let Some(Target::Name(global)) = self.type_name(&name.name).and_then(|t| t.target.clone()) else { return false };
                let value = self.target_of(path).and_then(|to| self.constants.get(&to).cloned());
                let Some(value) = value else { return true };
                self.constants.insert(global, value);
                false
            });
            if waiting.is_empty() || waiting.len() == before {
                return;
            }
        }
    }

    /// The name in the whole program of the type at `path`.
    fn target_of(&self, path: &[Ident]) -> Option<String> {
        let (last, inner) = path.split_last()?;
        let target = match inner {
            [] => self.type_name(&last.name)?.target.clone()?,
            _ => self.module_at(inner)?.types.get(&last.name)?.0.clone(),
        };
        if let Target::Name(name) = target { Some(name) } else { None }
    }

    /// A type or a constructor as a value. The value of a constant is in its place.
    fn value_at(&self, path: &[Ident], span: Span) -> Expr {
        match path {
            [id] if !self.ctor_names.contains(&id.name) => match self.constants.get(id.name.trim_start_matches(TOP)) {
                Some(kind) => Expr { kind: kind.clone(), span },
                None => path_expr(path, span),
            },
            _ => path_expr(path, span),
        }
    }

    /// Reports two types, or two constructors, with one name.
    pub fn reject_duplicates<'a>(&mut self, items: impl Iterator<Item = &'a Item>) {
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

    pub fn value(&self, name: &str) -> Option<&Value> {
        self.values.iter().rev().find_map(|s| s.get(name)).or_else(|| (name == "std" && self.std.module.is_some()).then_some(&self.std))
    }

    pub fn type_name(&self, name: &str) -> Option<&TypeName> {
        self.types.iter().rev().find_map(|s| s.get(name))
    }

    fn report_clash(&mut self, name: &str, (a, b): Clash, span: Span) {
        self.broken = true;
        self.diagnostics.push(
            Diagnostic::error("$ambiguousName", format!("`{name}` can be `{a}` or `{b}`"), span)
                .with_label("more than one `use` with `.*` brings it in")
                .with_help(format!("say which one, as in `{a}`, or leave one out with `except {{ {name} }}`")),
        );
    }

    /// A value that is read, by its name in the whole program.
    fn read(&mut self, id: &mut Ident) {
        match self.value(&id.name) {
            // `use` found it in another file.
            None if id.name == "derive" || id.name == DERIVE => {
                id.name = DERIVE.to_string();
                self.derives += 1;
            }
            None if self.wanted.is_prelude && PRIMITIVE_PARTS.contains(&id.name.as_str()) => id.name.insert(0, '~'),
            None if id.name.contains('~') => {}
            Some(Value { clash: Some(clash), .. }) => {
                let clash = clash.clone();
                self.report_clash(&id.name, clash, id.span);
            }
            Some(Value { global: Some(global), .. }) => id.name = global.clone(),
            Some(Value { module: Some(m), .. }) if m.origin == Origin::Std => self.std_as_value(id),
            Some(_) => {}
            None if !self.wanted.is_prelude && prelude_value(&id.name).is_some() => {
                id.name = prelude_value(&id.name).expect("just found");
                self.wanted.names.insert(id.name.clone());
            }
            // The file that is run could have such a name, which isn't meant.
            None if self.is_imported() && !PRELUDE_VALUES.contains(&id.name.as_str()) => id.name.push_str(UNBOUND),
            None => match id.name.as_str() {
                "println" | "eprintln" => self.wanted.effect("Writes"),
                "panic" => self.wanted.effect("Panics"),
                _ => {}
            },
        }
    }

    fn std_as_value(&mut self, id: &Ident) {
        self.broken = true;
        self.diagnostics.push(
            Diagnostic::error("$stdAsValue", format!("`{}` isn't a value", id.name), id.span)
                .with_label("the whole standard library")
                .with_help("name one of its modules, as in `std.list`"),
        );
    }

    /// The path that a type or constructor name stands for.
    fn read_type(&mut self, id: &Ident) -> Vec<Ident> {
        let here = |name: String| vec![Ident { name, span: id.span }];
        match self.type_name(&id.name) {
            Some(TypeName { clash: Some(clash), .. }) => {
                let clash = clash.clone();
                self.report_clash(&id.name, clash, id.span);
                vec![id.clone()]
            }
            Some(TypeName { target: Some(Target::Name(name)), .. }) => here(name.clone()),
            Some(TypeName { target: Some(Target::Path(path)), .. }) => {
                path.iter().map(|n| Ident { name: n.clone(), span: id.span }).collect()
            }
            Some(_) => vec![id.clone()],
            None if self.is_imported() && !PRELUDE_TYPES.contains(&id.name.as_str()) => here(format!("{}{UNBOUND}", id.name)),
            None => {
                self.wanted.names.insert(id.name.clone());
                vec![id.clone()]
            }
        }
    }

    /// The new name of a type that is declared here.
    fn rename(&self, id: &mut Ident) {
        if let Some(TypeName { target: Some(Target::Name(name)), .. }) = self.type_name(&id.name) {
            id.name = name.clone();
        }
    }

    /// The module that a path leads to.
    pub fn module_at(&self, path: &[Ident]) -> Option<Rc<Module>> {
        let (first, rest) = path.split_first()?;
        let mut module = self.value(&first.name)?.module.clone()?;
        for id in rest {
            let next = module.values.get(&id.name)?.module.clone()?;
            module = next;
        }
        Some(module)
    }

    /// Resolves `geo.Shape`, or `geo.area`, as far as the text says what it is. The rest is left
    /// to the type checker. `None` if it is reported.
    fn resolve(&mut self, path: &[Ident], kind: Kind) -> Option<Vec<Ident>> {
        let (last, inner) = path.split_last().expect("a path has names");
        let (root, inner) = inner.split_first().expect("a path has a module");
        let mut out = vec![root.clone()];
        let mut module = self.value(&root.name).and_then(|v| v.module.clone());
        if module.as_ref().is_none_or(|m| m.origin != Origin::Std) {
            self.read(&mut out[0]);
        }
        for (i, id) in inner.iter().enumerate() {
            let found = module.as_ref().and_then(|m| m.values.get(&id.name)).cloned();
            if let (None, Some(m)) = (&found, module.as_ref().filter(|m| m.is_closed_file())) {
                self.missing(&m.clone(), &path[..=i], id, Kind::Ctor);
                return None;
            }
            match found {
                Some(Value { global: Some(global), module: next, .. }) => {
                    let span = root.span.merge(id.span);
                    out = vec![Ident { name: global, span }];
                    module = next;
                }
                found => {
                    out.push(id.clone());
                    module = found.and_then(|v| v.module);
                }
            }
        }
        let before = root.span.merge(inner.last().map_or(root.span, |id| id.span));
        let whole = before.merge(last.span);
        let Some(m) = module else {
            out.push(last.clone());
            return Some(out);
        };
        if is_upper(&last.name) {
            match m.types.get(&last.name) {
                Some((Target::Name(name), false)) => return Some(vec![Ident { name: name.clone(), span: whole }]),
                // The names in it are those of `out`, unless it comes from another file.
                Some((Target::Path(to), false)) if m.origin != Origin::Signature => {
                    out = to.iter().map(|n| Ident { name: n.clone(), span: before }).collect();
                    out.last_mut().expect("a path has names").span = last.span;
                    return Some(out);
                }
                _ => {}
            }
        } else if let Some(Value { global: Some(name), .. }) = m.values.get(&last.name) {
            return Some(vec![Ident { name: name.clone(), span: whole }]);
        }
        if m.is_closed_file() && !m.values.contains_key(&last.name) {
            self.missing(&m, &path[..path.len() - 1], last, kind);
            return None;
        }
        out.push(last.clone());
        Some(out)
    }

    /// Reports a name that the file at `path` doesn't have.
    pub fn missing(&mut self, m: &Module, path: &[Ident], id: &Ident, kind: Kind) {
        let shown = path.iter().map(|p| shown_name(&p.name)).collect::<Vec<_>>().join(".");
        let (code, what) = match (is_upper(&id.name), kind) {
            (true, Kind::Type) => ("$unknownType", "type"),
            (true, Kind::TypeOrCtor) => ("$unknownType", "type or constructor"),
            (true, Kind::Ctor) if id.name.len() > 1 && !id.name.contains(char::is_lowercase) => ("$unboundConstructor", "constant"),
            (true, Kind::Ctor) => ("$unboundConstructor", "constructor"),
            (false, _) => ("$missingField", "definition"),
        };
        let mut d = Diagnostic::error(code, format!("`{shown}` has no {what} `{}`", id.name), id.span);
        if let Some(at) = m.hidden.get(&id.name) {
            d = d.with_label("private to its file").with_secondary(*at, "it is `@private` here");
        } else {
            d = d.with_label("not defined there");
            let is_std = m.origin == Origin::Std;
            if is_std && crate::std_files::is_planned(&id.name) {
                self.diagnostics.push(d.with_note(format!("`std.{}` is planned, but it isn't part of the compiler yet", id.name)));
                return;
            }
            let public = m.types.iter().filter(|(_, (_, private))| !private).map(|(n, _)| n).chain(m.values.keys());
            let all = is_std.then(crate::std_modules).into_iter().flatten();
            let same_case = public.map(|n| n as &str).chain(all.map(|n| n as &str)).filter(|n| is_upper(n) == is_upper(&id.name));
            if let Some(best) = crate::closest_match(&id.name, same_case) {
                d = d.with_suggestion(id.span, best, format!("did you mean `{best}`?"));
            }
        }
        self.diagnostics.push(d);
    }

    fn type_path(&mut self, path: &mut Vec<Ident>, kind: Kind) {
        *path = match &path[..] {
            [] => return,
            [id] => self.read_type(id),
            // Another definition of the root may hide it where this is read again.
            [root, ..] if self.value(&root.name).is_some_and(|v| v.global.is_some()) => {
                let mut to = self.resolve(path, kind).unwrap_or_else(|| path.clone());
                if to.len() > 1 && !to[0].name.starts_with(TOP) {
                    to[0].name.insert(0, TOP);
                }
                to
            }
            // What is reported here stops the compiler before anything else looks at it.
            _ => self.resolve(path, kind).unwrap_or_else(|| path.clone()),
        };
    }

    /// Names that keep their spelling in `f`.
    fn with_own_types(&mut self, names: impl Iterator<Item = String>, f: impl FnOnce(&mut Self)) {
        self.types.push(names.map(|n| (n, TypeName::default())).collect());
        f(self);
        self.types.pop();
    }

    /// Runs `f` in a scope of its own, with these names in it.
    fn scoped<R>(&mut self, names: impl IntoIterator<Item = String>, f: impl FnOnce(&mut Self) -> R) -> R {
        self.values.push(names.into_iter().map(|n| (n, Value::default())).collect());
        let r = f(self);
        self.values.pop();
        r
    }

    fn bind(&mut self, name: String) {
        self.values.last_mut().expect("inside a scope").insert(name, Value::default());
    }

    fn repeated(&mut self, f: impl FnOnce(&mut Self)) {
        let before = std::mem::replace(&mut self.repeats, true);
        f(self);
        self.repeats = before;
    }

    // ---- The walk ------------------------------------------------------------------------

    /// What an attribute mentions says nothing about how the program is checked.
    fn attrs(&mut self, attrs: &mut [Attr]) {
        if attrs.iter().all(|a| a.ty.is_none()) {
            return self.each_attr(attrs);
        }
        let names = std::mem::take(&mut self.wanted.names);
        self.each_attr(attrs);
        let mentioned = std::mem::replace(&mut self.wanted.names, names);
        self.wanted.mentioned.extend(mentioned);
    }

    fn each_attr(&mut self, attrs: &mut [Attr]) {
        for a in attrs {
            a.value.iter_mut().for_each(|e| self.expr(e, ""));
            a.ty.iter_mut().for_each(|t| self.ty(t));
        }
    }

    /// An item at the top of a file, with its new name.
    pub fn top_item(&mut self, item: &mut Item) {
        let prefix = self.prefix.clone();
        name_implicit(item, &prefix);
        let literal = match &item.kind {
            ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) => self.values[0].get(&id.name).and_then(|v| v.module.clone()),
            _ => None,
        };
        let derives = self.derives;
        self.with_literal(literal, |l| l.item(item, &prefix));
        if self.derives > derives {
            self.derive_in.insert(item.span);
        }
        let global = |l: &Self, id: &mut Ident| {
            if let Some(Value { global: Some(name), .. }) = l.values[0].get(&id.name) {
                id.name = name.clone();
            }
        };
        match &mut item.kind {
            ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) | ItemKind::Decl { name: id, .. } => global(self, id),
            ItemKind::Def(Def { lhs: DefLhs::Pat(p), .. }) => rename_binders(p, &mut |id| global(self, id)),
            _ => self.rename_declared(item),
        }
    }

    fn rename_declared(&mut self, item: &mut Item) {
        match &mut item.kind {
            ItemKind::TypeDef { name, .. } => self.rename(name),
            ItemKind::QuickEnum { name, variants, .. } => {
                self.rename(name);
                variants.iter_mut().for_each(|v| self.rename(&mut v.name));
            }
            ItemKind::CtorHead(decl) => self.rename(&mut decl.name),
            _ => {}
        }
    }

    fn item(&mut self, item: &mut Item, path: &str) {
        self.attrs(&mut item.attrs);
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
            ItemKind::ImplicitDef { .. } | ItemKind::ImplicitStmt(_) => unreachable!("`name_implicit` made them definitions"),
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
        if let DefLhs::Pat(p) = &mut def.lhs {
            self.scoped([], |l| l.pat(p));
        }
        let (path, own) = match &def.lhs {
            DefLhs::Name(id) => (join(path, &id.name), Some(id.name.clone())),
            _ => (String::new(), None),
        };
        // A function at the top of a file is found there, by its new name.
        let own = own.filter(|_| def.is_function() && self.values.len() > 1);
        let runs_often = def.is_function();
        let function = match &def.lhs {
            DefLhs::Name(id) if runs_often => Some(id.name.clone()),
            _ => None,
        };
        let mut takes = self.clauses.take().filter(|(name, _)| function.as_ref() == Some(name)).map_or(Vec::new(), |(_, takes)| takes);
        self.scoped(own, |l| {
            l.implicits(&mut def.implicits);
            let scope = l.values.last_mut().expect("inside a scope");
            if !def.implicits.is_empty() {
                let names = def.implicits.iter().map(|m| match &m.kind {
                    SigMemberKind::Value { name, .. } | SigMemberKind::TypeMember { name, .. } => name.name.clone(),
                });
                takes = names.map(|n| (n.clone(), scope[&n].clone())).collect();
            }
            scope.extend(takes.iter().cloned());
            def.params.iter_mut().for_each(|p| l.pat(p));
            def.ret.iter_mut().for_each(|(_, t)| l.ty(t));
            if !runs_often {
                l.expr(&mut def.body, &path);
            } else {
                l.repeated(|l| l.expr(&mut def.body, &path));
            }
        });
        self.clauses = function.map(|name| (name, takes));
    }

    fn with_literal(&mut self, m: Option<Rc<Module>>, f: impl FnOnce(&mut Self)) {
        self.literal = m.filter(|m| m.origin == Origin::Literal);
        f(self);
        self.literal = None;
    }

    /// Runs `f` where these names of the innermost scope mean the outer ones.
    fn outside(&mut self, own: impl IntoIterator<Item = String>, f: impl FnOnce(&mut Self)) {
        let scope = self.values.last_mut().expect("inside the module");
        let hidden: Vec<(String, Value)> = own.into_iter().filter_map(|n| scope.remove_entry(&n)).collect();
        f(self);
        self.values.last_mut().expect("still inside").extend(hidden);
    }

    /// Takes the types out of a module literal, and walks the rest with them in scope.
    fn members(&mut self, members: &mut Vec<ModuleMember>, path: &str) {
        // A literal without a path is inside something else.
        let known = if path.is_empty() { None } else { self.literal.take() };
        let module = known.unwrap_or_else(|| Rc::new(self.declare(members, path)));
        let mut own: Vec<Item> = Vec::new();
        let mut uses: Vec<UseStmt> = Vec::new();
        for m in members.iter_mut() {
            let ModuleMember::Item(item) = m else { continue };
            name_implicit(item, "");
            if let ItemKind::Use(u) = &item.kind {
                uses.push(u.clone());
            }
            if declared(item).is_empty() {
                continue;
            }
            self.reject_repeated(item);
            own.push(item.clone());
        }
        self.reject_duplicates(own.iter());
        let types = module.types.iter().map(|(n, (t, _))| (n.clone(), TypeName { target: Some(t.clone()), ..TypeName::default() }));
        self.types.push(types.collect());
        let known = |n: &String| module.values.get(n).and_then(|v| v.module.clone()).or_else(|| module.private.get(n).cloned());
        let names = crate::member_names(members);
        self.values.push(names.into_iter().map(|n| (n.clone(), Value { module: known(&n), ..Value::default() })).collect());
        let mut own = defined(members.iter().filter_map(|m| if let ModuleMember::Item(item) = m { Some(item) } else { None }));
        own.extend(members.iter().filter_map(|m| if let ModuleMember::Pun { name, .. } = m { Some((name.name.clone(), name.span)) } else { None }));
        members.extend(self.bring_in(&uses, &own).into_iter().map(ModuleMember::Item));
        self.name_constants(members.iter().filter_map(|m| if let ModuleMember::Item(item) = m { Some(item) } else { None }));
        let mut out: Vec<ModuleMember> = Vec::new();
        for m in members.drain(..) {
            match m {
                ModuleMember::Item(Item { kind: ItemKind::Use(_), .. }) => {}
                ModuleMember::Item(item) if !declared(&item).is_empty() => {
                    let private = is_private(&item);
                    for (id, ctor) in declared(&item) {
                        let (Target::Name(global), _) = &module.types[&id.name] else { unreachable!("a literal names its types") };
                        out.push(ModuleMember::Type { name: id.clone(), global: global.clone(), ctor, private });
                    }
                    self.lift(item);
                }
                ModuleMember::Item(mut item) => {
                    let own = match &item.kind {
                        ItemKind::Def(def @ Def { lhs: DefLhs::Name(id), .. }) if !def.is_function() => vec![id.name.clone()],
                        ItemKind::Def(Def { lhs: DefLhs::Pat(p), .. }) => bound_names(p),
                        _ => Vec::new(),
                    };
                    let literal = own.first().and_then(|n| self.value(n)).and_then(|v| v.module.clone());
                    self.outside(own, |l| l.with_literal(literal, |l| l.item(&mut item, path)));
                    out.push(ModuleMember::Item(item));
                }
                ModuleMember::Pun { name, mut path, span } => {
                    self.outside([name.name.clone()], |l| l.pun(&mut path));
                    out.push(ModuleMember::Pun { name, path, span });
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

    fn pun(&mut self, path: &mut Vec<Ident>) {
        match &mut path[..] {
            [] => {}
            [id] => self.read(id),
            _ => *path = self.resolve(path, Kind::Ctor).unwrap_or_else(|| path.clone()),
        }
    }

    /// Moves a type declaration to the top of the program, under its full name.
    fn lift(&mut self, mut item: Item) {
        self.item(&mut item, "");
        self.rename_declared(&mut item);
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
        let types = module.types.into_iter().map(|(n, (t, _))| (n, TypeName { target: Some(t), ..TypeName::default() }));
        self.types.push(types.collect());
        self.name_constants(own.iter());
        self.values.push(HashMap::new());
        for mut s in std::mem::take(stmts) {
            if let Stmt::Item(item) = &mut s {
                name_implicit(item, "");
            }
            match &mut s {
                Stmt::Expr(e) => self.expr(e, ""),
                Stmt::Item(Item { kind: ItemKind::Use(u), .. }) => {
                    let found = self.find_use(u);
                    for mut def in found.defs() {
                        self.item(&mut def, "");
                        stmts.push(Stmt::Item(def));
                    }
                    // From here on.
                    self.insert_all(found);
                    continue;
                }
                Stmt::Item(item) if !declared(item).is_empty() => {
                    self.lift(item.clone());
                    continue;
                }
                Stmt::Item(item) => {
                    let names = self.values_of(item, "");
                    let literal = names.first().and_then(|(_, v)| v.module.clone());
                    self.with_literal(literal, |l| l.item(item, ""));
                    self.values.last_mut().expect("inside the block").extend(names);
                }
            }
            stmts.push(s);
        }
        self.values.pop();
        self.types.pop();
    }

    fn sig(&mut self, members: &mut [SigMember]) {
        for m in members.iter() {
            if let SigMemberKind::Value { name, .. } = &m.kind {
                self.wanted.member(&name.name);
            }
        }
        let names: Vec<&str> = members
            .iter()
            .map(|m| match &m.kind {
                SigMemberKind::Value { name, .. } | SigMemberKind::TypeMember { name, .. } => name.name.as_str(),
            })
            .collect();
        self.wanted.arithmetic(&names);
        self.hides_types |= members.iter().any(|m| match &m.kind {
            SigMemberKind::Value { name, .. } => is_upper(&name.name),
            SigMemberKind::TypeMember { .. } => false,
        });
        let own: Vec<String> = members
            .iter()
            .map(|m| match &m.kind {
                SigMemberKind::Value { name, .. } | SigMemberKind::TypeMember { name, .. } => name.name.clone(),
            })
            .filter(|n| is_upper(n))
            .collect();
        self.with_own_types(own.into_iter(), |l| {
            for m in members {
                match &mut m.kind {
                    SigMemberKind::Value { ty, .. } => l.ty(ty),
                    SigMemberKind::TypeMember { params, ty, .. } => {
                        let params: Vec<String> = params.iter().map(|p| p.name.name.clone()).collect();
                        l.with_own_types(params.into_iter(), |l| l.ty(ty));
                    }
                }
            }
        });
    }

    /// Brings implicit parameters into scope. Each can mention the ones before it.
    fn implicits(&mut self, implicits: &mut [SigMember]) {
        self.wanted.implicits |= !implicits.is_empty();
        for m in implicits {
            let (SigMemberKind::Value { name, ty, .. } | SigMemberKind::TypeMember { name, ty, .. }) = &mut m.kind;
            let module = self.signature(ty, &[]).map(Rc::new);
            self.ty(ty);
            let value = Value { module, implicit: true, ..Value::default() };
            self.values.last_mut().expect("inside a scope").insert(name.name.clone(), value);
        }
    }

    fn ty(&mut self, t: &mut TypeExpr) {
        let is_tuple = matches!(t.kind, TypeKind::Tuple(_));
        match &mut t.kind {
            TypeKind::Named { path, args } => {
                self.type_path(path, Kind::Type);
                args.iter_mut().for_each(|a| self.ty(a));
            }
            TypeKind::Var { args: xs, .. } | TypeKind::Tuple(xs) | TypeKind::Union(xs) | TypeKind::Inter(xs) => {
                if is_tuple {
                    self.wanted.tuple(xs.len());
                }
                xs.iter_mut().for_each(|x| self.ty(x));
            }
            TypeKind::Diff(a, b) => {
                self.ty(a);
                self.ty(b);
            }
            TypeKind::Fn { implicits, params, ret } => {
                self.wanted.implicits |= !implicits.is_empty();
                for m in implicits {
                    let (SigMemberKind::Value { ty, .. } | SigMemberKind::TypeMember { ty, .. }) = &mut m.kind;
                    self.ty(ty);
                }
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

    /// Walks a pattern and binds its names, left to right: a default sees the names before it.
    fn pat(&mut self, p: &mut Pat) {
        match &mut p.kind {
            PatKind::Bind(n) => self.bind(n.clone()),
            PatKind::Ctor { path, args } => {
                self.type_path(path, Kind::Ctor);
                args.iter_mut().for_each(|a| self.pat(a));
            }
            PatKind::Typed { pat, ty } => {
                let module = self.signature(ty, &[]).map(Rc::new);
                self.ty(ty);
                self.pat(pat);
                if let PatKind::Bind(n) = &pat.kind {
                    self.values.last_mut().expect("inside a scope").insert(n.clone(), Value { module, ..Value::default() });
                }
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
                    self.bind(f.bind.name.clone());
                }
            }
            PatKind::Range { start, end, .. } => {
                self.expr(start, "");
                self.expr(end, "");
            }
            PatKind::As { pat, name } => {
                self.pat(pat);
                self.bind(name.name.clone());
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

    fn branches(&mut self, branches: &mut [Branch]) {
        for b in branches {
            self.scoped(b.as_name.iter().map(|n| n.name.clone()), |l| {
                b.patterns.iter_mut().for_each(|p| l.pat(p));
                b.guard.iter_mut().for_each(|g| l.expr(g, ""));
                l.expr(&mut b.body, "");
            });
        }
    }

    fn cond(&mut self, e: &mut Expr) -> CondNames {
        match &mut e.kind {
            ExprKind::Paren(inner) => self.cond(inner),
            ExprKind::Unary { op: UnaryOp::Not, expr } => {
                let (then, otherwise) = self.cond(expr);
                (otherwise, then)
            }
            ExprKind::Binary { op: BinOp::And, lhs, rhs } => {
                let (mut then, _) = self.cond(lhs);
                let more = self.scoped(then.clone(), |l| l.cond(rhs).0);
                then.extend(more);
                (then, Vec::new())
            }
            ExprKind::Is { expr, target } => {
                self.expr(expr, "");
                match target {
                    IsTarget::Pat(p) => {
                        self.scoped([], |l| l.pat(p));
                        (bound_names(p), Vec::new())
                    }
                    IsTarget::Type(t) => {
                        self.ty(t);
                        CondNames::default()
                    }
                }
            }
            _ => {
                self.expr(e, "");
                CondNames::default()
            }
        }
    }

    /// `path` is the name of the definition that `e` is the value of.
    pub fn expr(&mut self, e: &mut Expr, path: &str) {
        match &mut e.kind {
            ExprKind::UpperIdent(name) if self.value(name).is_some_and(|v| v.implicit) => {
                e.kind = ExprKind::Ident(std::mem::take(name));
            }
            ExprKind::UpperIdent(name) => {
                let to = self.read_type(&Ident { name: name.clone(), span: e.span });
                *e = self.value_at(&to, e.span);
            }
            ExprKind::Ident(name) => {
                let mut id = Ident { name: std::mem::take(name), span: e.span };
                self.read(&mut id);
                *name = id.name;
            }
            ExprKind::Import(file) => {
                e.kind = match self.imports.get(file) {
                    Some(i) => ExprKind::Ident(file_value(&self.stems[*i])),
                    // Reported when the files were loaded.
                    None => ExprKind::Error,
                };
            }
            ExprKind::Field { .. } => {
                if let Some(path) = value_path(e) {
                    let (last, inner) = path.split_last().expect("a path has names");
                    if let Some(value) = self.module_at(inner).and_then(|m| m.constants.get(&last.name).cloned()) {
                        e.kind = value;
                        return;
                    }
                    let to = self.resolve(&path, Kind::Ctor);
                    *e = to.map_or(Expr { kind: ExprKind::Error, span: e.span }, |to| self.value_at(&to, e.span));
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
            ExprKind::Postfix { op, expr: x } => {
                if *op == PostfixOp::Unwrap {
                    self.wanted.effect("Panics");
                    self.wanted.shows_errors();
                }
                self.expr(x, "");
            }
            ExprKind::MetaRead { target: x, .. } | ExprKind::Unary { expr: x, .. } => self.expr(x, ""),
            ExprKind::Todo(x) => x.iter_mut().for_each(|x| self.expr(x, "")),
            ExprKind::String(parts) => {
                for p in parts {
                    if let StrPart::Interp(x) = p {
                        self.expr(x, "");
                    }
                }
            }
            ExprKind::Tuple(xs) => {
                self.wanted.tuple(xs.len());
                xs.iter_mut().for_each(|x| self.expr(x, ""));
            }
            ExprKind::List { items, rest } => {
                items.iter_mut().for_each(|x| self.expr(x, ""));
                rest.iter_mut().for_each(|x| self.expr(x, ""));
            }
            ExprKind::Block { stmts, .. } => self.block(stmts),
            ExprKind::ImplicitApp { target, args } => {
                self.expr(target, "");
                for a in args {
                    match a {
                        ImplicitArg::Positional(x) | ImplicitArg::Named { value: x, .. } => self.expr(x, ""),
                        ImplicitArg::Pun(path, _) => self.pun(path),
                    }
                }
            }
            ExprKind::App { callee, args } => {
                self.expr(callee, "");
                args.iter_mut().for_each(|x| self.expr(x, ""));
            }
            ExprKind::Binary { op, .. } | ExprKind::OpRef(op) if self.value(&op.function_name()).is_some() => {
                // `(*) a b = …` in scope: the operator is a call of that.
                let callee = Expr { kind: ExprKind::Ident(op.function_name()), span: e.span };
                match std::mem::replace(&mut e.kind, ExprKind::Error) {
                    ExprKind::Binary { lhs, rhs, .. } => {
                        // The name is between its operands.
                        let span = Span { start: lhs.span.end, end: rhs.span.start, ..e.span };
                        let callee = Box::new(Expr { span, ..callee });
                        e.kind = ExprKind::App { callee, args: vec![*lhs, *rhs] };
                    }
                    _ => *e = callee,
                }
                self.expr(e, "");
            }
            ExprKind::Binary { lhs: a, rhs: b, .. } | ExprKind::Range { start: a, end: b, .. } => {
                self.expr(a, "");
                self.expr(b, "");
            }
            ExprKind::Is { .. } => {
                self.cond(e);
            }
            ExprKind::Lambda { implicits, params, ret, body } => {
                self.scoped([], |l| {
                    l.implicits(implicits);
                    params.iter_mut().for_each(|p| l.pat(p));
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
                let (then, otherwise) = self.cond(cond);
                self.scoped(then, |l| l.expr(then_branch, ""));
                self.scoped(otherwise, |l| else_branch.iter_mut().for_each(|x| l.expr(x, "")));
            }
            ExprKind::For { pat, source, body } => {
                if !is_plain_source(source) {
                    self.wanted.sequence();
                }
                self.expr(source, "");
                self.scoped([], |l| {
                    l.pat(pat);
                    l.repeated(|l| l.expr(body, ""));
                });
            }
            ExprKind::Int(_)
            | ExprKind::Float(_)
            | ExprKind::Atom(_)
            | ExprKind::Unit
            | ExprKind::OpRef(_)
            | ExprKind::Hole
            | ExprKind::Error => {}
        }
    }
}

/// The value of a whole file.
pub(crate) fn file_value(stem: &str) -> String {
    join(stem, "~file")
}

/// `geo.area` or `geo.Circle` as a path, if `e` is written as one.
pub(crate) fn value_path(e: &Expr) -> Option<Vec<Ident>> {
    match &e.kind {
        ExprKind::Ident(n) => Some(vec![Ident { name: n.clone(), span: e.span }]),
        ExprKind::Field { target, field } => {
            let mut path = value_path(target)?;
            path.push(field.clone());
            Some(path)
        }
        _ => None,
    }
}

fn path_expr(path: &[Ident], span: Span) -> Expr {
    let mut path = path.to_vec();
    path[0].name = path[0].name.trim_start_matches(TOP).to_string();
    match &path[..] {
        [id] if is_upper(crate::names::declared_name(&id.name)) => Expr { kind: ExprKind::UpperIdent(id.name.clone()), span },
        _ => Expr { span, ..pun_expr(&path) },
    }
}

/// Gives `implicit T = …` and `implicit e` names that nobody can write, so they are definitions like
/// any other from here on.
pub(crate) fn name_implicit(item: &mut Item, prefix: &str) {
    let Some(own) = implicit_name(item) else { return };
    let marker = marker("implicit", item.span);
    let nothing = ItemKind::ImplicitStmt(Expr { kind: ExprKind::Error, span: item.span });
    let name = |span: Span| DefLhs::Name(Ident { name: join(prefix, &own), span });
    item.kind = match std::mem::replace(&mut item.kind, nothing) {
        ItemKind::ImplicitDef { implicits, ty, body } => ItemKind::Def(Def {
            lhs: name(ty.span),
            implicits,
            params: Vec::new(),
            op: DefOp::Check,
            op_span: ty.span,
            ret: Some((AscribeKind::Transparent, ty)),
            body,
        }),
        ItemKind::ImplicitStmt(body) => ItemKind::Def(Def {
            lhs: name(body.span),
            implicits: Vec::new(),
            params: Vec::new(),
            ret: None,
            op: DefOp::Infer,
            op_span: body.span,
            body,
        }),
        other => {
            item.kind = other;
            return;
        }
    };
    item.attrs.push(marker);
}

/// `@name`
pub(crate) fn marker(name: &str, span: Span) -> Attr {
    Attr { path: vec![Ident { name: name.into(), span }], value: None, ty: None, is_doc_comment: false, span }
}

/// The name of the implicit that `item` defines, before `name_implicit` puts its file in front.
pub(crate) fn implicit_name(item: &Item) -> Option<String> {
    match &item.kind {
        ItemKind::ImplicitDef { ty, .. } => Some(format!("{IMPLICIT}{}", ty.span.start)),
        ItemKind::ImplicitStmt(body) => Some(format!("{IMPLICIT_FROM}{}", body.span.start)),
        ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) | ItemKind::Decl { name: id, .. } if item.attrs.iter().any(|a| a.is("implicit")) => {
            Some(id.name.clone())
        }
        _ => None,
    }
}

fn rename_binders(p: &mut Pat, rename: &mut dyn FnMut(&mut Ident)) {
    let span = p.span;
    match &mut p.kind {
        PatKind::Bind(n) => {
            let mut id = Ident { name: std::mem::take(n), span };
            rename(&mut id);
            *n = id.name;
        }
        PatKind::Ctor { args: ps, .. } | PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter_mut().for_each(|p| rename_binders(p, rename)),
        PatKind::Typed { pat, .. } => rename_binders(pat, rename),
        PatKind::As { pat, name } => {
            rename_binders(pat, rename);
            rename(name);
        }
        PatKind::List { items, rest } => {
            items.iter_mut().for_each(|p| rename_binders(p, rename));
            rest.iter_mut().for_each(|p| rename_binders(p, rename));
        }
        PatKind::Module(fields) => fields.iter_mut().for_each(|f| rename(&mut f.bind)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::link::{link, LinkResult, Source};
    use crate::parser::parse;

    fn lifted(src: &str) -> LinkResult {
        let parsed = parse(FileId(0), src);
        assert!(parsed.diagnostics.is_empty(), "{:?}", parsed.diagnostics);
        let mut result = link(vec![Source::alone(parsed.file)]);
        result.file.items.retain(|i| !crate::is_prelude(i.span.file));
        result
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

    /// `S` in `S.show` is a parameter, not a constructor, in every clause of its function.
    #[test]
    fn implicit_parameters_are_values_in_each_clause() {
        let bases = |src: &str| -> Vec<bool> {
            let is_value = |item: Item| {
                let ItemKind::Def(def) = item.kind else { return None };
                let ExprKind::Field { target: base, .. } = def.body.kind else { return None };
                Some(matches!(base.kind, ExprKind::Ident(_)))
            };
            lifted(src).file.items.into_iter().filter_map(is_value).collect()
        };
        assert_eq!(bases("f .{S: { x: Int }} 1 := S.x\nf 2 := S.x"), [true, true]);
        assert_eq!(bases("f .{S: { x: Int }} 1 := S.x\ng 2 := S.x"), [true, false]);
        assert_eq!(bases("f .{S: { x: Int }} 1 := (f 1 := 2; f 1)\nf 2 := S.x"), [true]);
    }

    /// An implicit without a name gets one that no program can write.
    #[test]
    fn implicits_without_a_name_become_definitions() {
        let items = lifted("T :: { x: Int }\na := { x := 1 }\nimplicit T = { x = 2 }\nimplicit a").file.items;
        let defs: Vec<(String, bool)> = items
            .iter()
            .filter_map(|item| match &item.kind {
                ItemKind::Def(Def { lhs: DefLhs::Name(id), .. }) => Some((id.name.clone(), item.attrs.iter().any(|a| a.is("implicit")))),
                _ => None,
            })
            .collect();
        assert_eq!(defs.len(), 3);
        assert_eq!(defs[0], ("a".to_string(), false));
        assert!(defs[1].1 && defs[2].1 && defs[1].0 != defs[2].0);
        let item = parse(FileId(0), "implicit log.Logs = { x = 1 }").file.items.remove(0);
        assert!(matches!(item.kind, ItemKind::ImplicitDef { .. }), "{item:?}");
        assert!(!defs[1].0.chars().all(|c| c.is_alphanumeric() || c == '_'), "{}", defs[1].0);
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
}
