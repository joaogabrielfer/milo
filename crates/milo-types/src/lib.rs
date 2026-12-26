//! The Milo type checker (milestone M3). See `DESIGN.md`.

mod compact;
mod families;
mod infer;
mod narrow;
mod packages;
mod pure;
mod simplify;
mod solve;
mod table;
mod types;

use milo_syntax::ast::{Expr, File, TypeExpr};
use milo_syntax::{about_source, Diagnostic, Span};
use milo_syntax::hash::{HashMap, HashSet};

pub use table::{TypeAt, TypeTable};

/// The inferred type of a top-level binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingType {
    pub name: String,
    pub span: Span,
    /// The type as Milo source, e.g. `(Int, Int) -> Int`.
    pub ty: String,
}

/// How `?`, `?!`, `!!` and `??` split a type: what fails, and what success unwraps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TryRow {
    /// `Err _` fails, and everything else passes through as it is.
    Fallible,
    /// `Err _` fails, and `Ok x` gives `x`.
    Result,
    /// `None` fails, and `Some x` gives `x`.
    Option,
    /// `None` fails, and everything else passes through as it is.
    Nullable,
    /// A module of the program says it, which is the evidence at the same place.
    Module,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TryFact {
    pub row: TryRow,
    /// The operand's type, if it can't fail.
    pub useless: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LooseFact {
    /// Whether an `Err` leaves the block.
    pub propagates: bool,
    /// The type of the value that is dropped, if it isn't `()`.
    pub unused: Option<String>,
}

/// What the types say about expressions, for `milo-hir`. Keyed by the whole expression.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub tries: HashMap<Span, TryFact>,
    /// Loose statements and `for` bodies.
    pub loose: HashMap<Span, LooseFact>,
    /// The fields of a module literal that spreads another module, in order.
    pub modules: HashMap<Span, Vec<FieldFact>>,
    /// Calls that leave out the last argument, a module of options: the call and its callee,
    /// because both calls of `f >> g` have the same span.
    pub omitted: HashSet<(Span, Span)>,
    /// What a path that starts at a value names (`counter.Counter`), by the span of the path.
    pub paths: HashMap<Span, PathFact>,
    /// Types to test for at run time that have types of their own (`{ T :: Int; x: T }`) or take
    /// types that take types (`HasBox Option`), with those replaced by what they are.
    pub tests: HashMap<Span, TypeExpr>,
    /// The implicit arguments that a use is given, by the expression that takes them: the name of
    /// what takes them, or all of `f.{…}`.
    pub evidence: HashMap<Span, Vec<Evidence>>,
    /// The implicit parameters that inference adds to a function, after the ones it declares, by
    /// the name of its first clause.
    pub forwarded: HashMap<Span, Vec<String>>,
    /// Expressions that become a function of these implicit parameters, because of where they go.
    pub receives: HashMap<Span, Vec<String>>,
    /// The types of implicit parameters whose signature the prelude doesn't have yet. Nothing is
    /// passed for them, as if they weren't there.
    pub planned: HashSet<Span>,
    /// The definitions of the prelude that nothing uses, which weren't checked.
    pub unused: HashSet<String>,
}

/// Where the evidence for the value in `"$(x)"` is: at `x` with its parentheses, because `x` may
/// take some itself.
pub fn interpolated(x: &Expr) -> Span {
    Span { start: x.span.start - 1, end: x.span.end + 1, ..x.span }
}

/// A module for an implicit parameter.
#[derive(Debug, Clone, PartialEq)]
pub enum Evidence {
    /// The argument of `f.{…}` at this place.
    Given(usize),
    /// A definition or a parameter, by its `evidence_name`, with the implicit arguments that it
    /// takes itself.
    Name(String, Vec<Evidence>),
    /// A module for a union, made from the ones of its cases.
    Cases(Cases, Vec<Evidence>),
    /// An operator that needs no module, because the runtime does what the prelude's would.
    Native,
    /// The same for showing a `String`, which is its own text.
    Text,
    /// For a case of a union without an `Error`: a module whose text is how the runtime shows it.
    Shown,
}

/// How to tell the cases of a union apart.
#[derive(Debug, Clone, PartialEq)]
pub struct Cases {
    /// `Eq`, `Hash`, `Showable` or `Error`. `Ord` only for a type without values.
    pub signature: &'static str,
    /// The run-time test of each case. The last one is what is left.
    pub tests: Vec<TypeExpr>,
}

impl Evidence {
    /// The names in it.
    pub fn names(&self) -> Vec<&str> {
        match self {
            Evidence::Given(_) | Evidence::Native | Evidence::Text | Evidence::Shown => Vec::new(),
            Evidence::Cases(_, args) => args.iter().flat_map(Evidence::names).collect(),
            Evidence::Name(n, args) => std::iter::once(n.as_str()).chain(args.iter().flat_map(Evidence::names)).collect(),
        }
    }
}

/// A type or constructor in a module, in terms of what the file declares.
#[derive(Debug, Clone, PartialEq)]
pub enum PathFact {
    Ctor(String),
    Type { params: Vec<String>, body: TypeExpr },
}

/// Where a field of a module literal comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldFact {
    pub name: String,
    /// `None` for a member of the literal, else the spread that has it, counting from 0.
    pub spread: Option<usize>,
    /// Whether the spread module may not have it.
    pub optional: bool,
}

/// How a binding's type compares with its `@expect_type`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeMatch {
    Same,
    /// The binding could be declared with the expected type, but its own says more: `Int`
    /// where `Any` is expected, or `'A -> 'A` where `Int -> Int` is.
    Narrower,
    Different,
    /// Part of a type is still `?`.
    Unknown,
}

/// An `@expect_type` attribute, for `milo test`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedType {
    pub name: String,
    /// The attribute.
    pub span: Span,
    /// Where the expected type is written; `None` for `@expect_type` without one.
    pub expected: Option<Span>,
    /// The result, with the binding's type. `None` if there is nothing to compare: no
    /// expected type, or a declaration that isn't a binding.
    pub outcome: Option<(TypeMatch, String)>,
}

pub struct CheckResult {
    pub diagnostics: Vec<Diagnostic>,
    /// The file's top-level bindings, in the order they were checked.
    top: Vec<(String, Span, types::Ty)>,
    pub facts: Facts,
    pub expected_types: Vec<ExpectedType>,
    pub types: TypeTable,
}

impl CheckResult {
    /// Top-level bindings in the order they were checked (dependencies first). Writing types out
    /// takes longer than checking them, so it happens only here.
    pub fn bindings(&self) -> Vec<BindingType> {
        let show = |(name, span, ty): &(String, Span, types::Ty)| BindingType {
            name: name.clone(),
            span: *span,
            ty: self.types.names.show(&self.types.solver.display(ty, true), span.file),
        };
        self.top.iter().map(show).collect()
    }
}

/// Type-checks a file that has already passed name resolution (`milo-hir`).
pub fn check_file(file: &File) -> CheckResult {
    let mut c = infer::Checker::new();
    c.check_file(file);
    let top = c
        .top
        .iter()
        // The names that `link` makes up have a `~`, and those of other files too.
        .filter(|b| b.span.file == file.span.file && !b.name.contains('~'))
        .map(|b| (b.name.clone(), b.span, b.shown.clone()))
        .collect();
    let globals = c.top.iter().map(|b| (b.name.clone(), b.shown.clone())).collect();
    let mut diagnostics: Vec<Diagnostic> = c.diags.into_iter().map(|d| about_source(&file.derived, d)).collect();
    diagnostics.sort_by_key(|d| (d.span.file, d.span.start));
    diagnostics.iter_mut().for_each(|d| file.names.show_in(d));
    for e in &mut c.expected {
        e.name = file.names.show(&e.name, e.span.file);
        e.outcome.iter_mut().for_each(|(_, ty)| *ty = file.names.show(ty, e.span.file));
    }
    CheckResult {
        diagnostics,
        top,
        facts: c.facts,
        expected_types: c.expected,
        types: TypeTable { solver: c.s, notes: c.notes, owners: c.owners, locals: c.locals, globals, names: file.names.clone() },
    }
}
