mod implicits;
mod init_order;
mod modules;

use implicits::{native_of, Call, Clause, Takes};
use milo_ir::{
    prelude_ctors, BlockId, BuiltinId, CaptureSource, CtorId, FnId, IrBinOp, IrBranch, IrCtor,
    IrExpect, IrExpr, IrExprKind, IrFn, IrGlobal, IrPat, IrPatField, IrPatFieldKind, IrProgram,
    IrStmt, IrTest, IrTypeTag, IrUnaryOp, CTOR_BREAK, CTOR_CONS, CTOR_CONTINUE, CTOR_EQUAL, CTOR_ERR, CTOR_GREATER,
    CTOR_LESS, CTOR_NIL, CTOR_NONE, CTOR_OK, CTOR_SOME,
};
use milo_syntax::ast::*;
use milo_syntax::{is_prelude, bound_idents, closest_match, declared_name, path_span, shown_name, unbound_note, Diagnostic, FileId, Names, Severity, Span};
use milo_types::{Facts, PathFact, TryRow};
use std::collections::{HashMap, HashSet};

/// A lint level, set with `@lints.<name> = $allow | $warn | $deny` on a declaration or
/// `@module.lints.<name>` for the whole file (docs/01, built-in attributes).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LintLevel {
    Allow,
    Warn,
    Deny,
}

/// The lints the compiler knows, with their default level. `shadowing` and `implicit_drop`
/// are named in `docs/` and accepted in `@lints`, but nothing reports them yet.
const LINTS: &[(&str, LintLevel)] = &[
    ("as_type_test", LintLevel::Warn),
    ("shadowing", LintLevel::Warn),
    ("unused_value", LintLevel::Warn),
    ("implicit_drop", LintLevel::Warn),
    ("useless_try", LintLevel::Warn),
];

pub struct LowerResult {
    pub program: IrProgram,
    pub diagnostics: Vec<Diagnostic>,
}

/// Lower a parsed Milo file into Core IR (`milo-ir`), resolving constructors,
/// lexical scopes, multi-clause functions, patterns, `is`, `for`, pipes/holes,
/// string interpolation, and tail-call positions.
///
/// It runs twice. This first run reports the names that don't resolve, which the type
/// checker relies on; its program is not meant to be run. Then `lower_checked` produces the
/// real one, because what `?` and a loose statement do depends on their types.
pub fn lower_file(file: &File) -> LowerResult {
    lower(file, None)
}

/// Lowers a file that type-checks. Its diagnostics include those of `lower_file`.
pub fn lower_checked(file: &File, facts: &Facts) -> LowerResult {
    lower(file, Some(facts))
}

fn lower(file: &File, facts: Option<&Facts>) -> LowerResult {
    let mut lowerer = Lowerer::new(facts.cloned().unwrap_or_default(), file.names.clone());
    lowerer.names_only = facts.is_none();
    lowerer.lower_file(file);
    let (init_order, cycles) = init_order::init_order(&lowerer.globals, &lowerer.functions);
    for diag in cycles {
        lowerer.emit_diag(diag);
    }
    let mut diagnostics = lowerer.diagnostics;
    diagnostics.iter_mut().for_each(|d| file.names.show_in(d));
    lowerer.functions.iter_mut().for_each(|f| f.name = shown_name(&f.name));
    lowerer.globals.iter_mut().for_each(|g| g.name = shown_name(&g.name));
    lowerer.tests.iter_mut().for_each(|t| t.name = shown_name(&t.name));
    lowerer.expects.iter_mut().for_each(|e| e.name = shown_name(&e.name));
    LowerResult {
        program: IrProgram {
            constructors: Lowerer::shown_ctors(lowerer.constructors),
            functions: lowerer.functions,
            globals: lowerer.globals,
            init_order,
            main_fn: lowerer.main_fn,
            tests: lowerer.tests,
            expects: lowerer.expects,
        },
        diagnostics,
    }
}

struct FnCtx {
    /// The local functions that this one can call by name: itself, and the ones it is
    /// mutually recursive with. They all have the same captures, so any of them can be made
    /// from inside another (`IrExprKind::Sibling`).
    siblings: Vec<(String, FnId)>,
    /// A top-level value's expression, which isn't inside any function.
    is_value: bool,
    scopes: Vec<HashMap<String, u16>>,
    block_stack: Vec<BlockId>,
    next_local: u16,
    captures: Vec<(String, CaptureSource)>,
    /// The locals that are functions of implicit arguments (see `implicits.rs`).
    takes: HashMap<u16, Takes>,
}

impl FnCtx {
    fn new(siblings: Vec<(String, FnId)>, captures: Vec<(String, CaptureSource)>) -> Self {
        Self {
            siblings,
            is_value: false,
            scopes: vec![HashMap::new()],
            block_stack: Vec::new(),
            next_local: 0,
            captures,
            takes: HashMap::new(),
        }
    }

    fn for_value() -> Self {
        Self { is_value: true, ..Self::new(Vec::new(), Vec::new()) }
    }

    fn alloc_local(&mut self, name: Option<String>) -> u16 {
        let slot = self.next_local;
        self.next_local += 1;
        if let Some(n) = name {
            self.scopes.last_mut().unwrap().insert(n, slot);
        }
        slot
    }

    fn bind_existing(&mut self, name: String, slot: u16) {
        self.scopes.last_mut().unwrap().insert(name, slot);
    }

    fn lookup_local(&self, name: &str) -> Option<u16> {
        for scope in self.scopes.iter().rev() {
            if let Some(&slot) = scope.get(name) {
                return Some(slot);
            }
        }
        None
    }

    fn lookup_sibling(&self, name: &str) -> Option<FnId> {
        self.siblings.iter().find(|(n, _)| n == name).map(|(_, id)| *id)
    }

    fn lookup_capture(&self, name: &str) -> Option<u16> {
        self.captures
            .iter()
            .position(|(n, _)| n == name)
            .map(|i| i as u16)
    }
}

/// The globals of a top-level pattern.
struct TopPattern {
    /// Holds a tuple of everything it binds, unless that is one name.
    all: Option<u16>,
    /// One for each name.
    slots: Vec<u16>,
}

/// The names of an or-pattern: their slots, whether this is the first alternative (the one that
/// makes them), and the names that this alternative has bound so far.
type OrNames = (HashMap<String, u16>, bool, HashSet<String>);

/// A sum type as run-time tests see it.
#[derive(Clone)]
struct SumShape {
    params: Vec<String>,
    variants: Vec<SumVariant>,
}

#[derive(Clone)]
struct SumVariant {
    /// The test for the variant alone.
    tag: IrTypeTag,
    /// The payload types; `None` for a payload without a written type.
    payload: Vec<Option<TypeExpr>>,
}

/// The type names that `ty` mentions.
fn mentioned_types<'a>(ty: &'a TypeExpr, out: &mut Vec<&'a str>) {
    match &ty.kind {
        TypeKind::Named { path, args } => {
            out.extend(path.last().map(|i| i.name.as_str()));
            args.iter().for_each(|a| mentioned_types(a, out));
        }
        TypeKind::Var { args: ts, .. } | TypeKind::Tuple(ts) | TypeKind::Union(ts) | TypeKind::Inter(ts) => {
            ts.iter().for_each(|t| mentioned_types(t, out));
        }
        TypeKind::Diff(a, b) => {
            mentioned_types(a, out);
            mentioned_types(b, out);
        }
        TypeKind::Fn { params, ret, .. } => {
            params.iter().for_each(|t| mentioned_types(t, out));
            mentioned_types(ret, out);
        }
        TypeKind::Sig(members) => members.iter().for_each(|m| match &m.kind {
            SigMemberKind::Value { ty, .. } | SigMemberKind::TypeMember { ty, .. } => mentioned_types(ty, out),
        }),
        _ => {}
    }
}

fn ctor_tag(id: CtorId, payload: Vec<IrTypeTag>) -> IrTypeTag {
    if payload.iter().all(|t| *t == IrTypeTag::Any) {
        IrTypeTag::Ctor(id)
    } else {
        IrTypeTag::CtorOf(id, payload)
    }
}

fn sources(captures: Vec<(String, CaptureSource)>) -> Vec<CaptureSource> {
    captures.into_iter().map(|(_, src)| src).collect()
}

struct Lowerer {
    constructors: Vec<IrCtor>,
    ctor_names: HashMap<String, CtorId>,
    ctor_spans: HashMap<CtorId, Span>,
    type_tags: HashMap<String, IrTypeTag>,
    /// Parameters and body of each `::` definition.
    type_aliases: HashMap<String, (Vec<String>, TypeExpr)>,
    sums: HashMap<String, SumShape>,
    functions: Vec<IrFn>,
    globals: Vec<IrGlobal>,
    global_names: HashMap<String, u16>,
    global_spans: HashMap<String, Span>,
    main_fn: Option<FnId>,
    tests: Vec<IrTest>,
    expects: Vec<IrExpect>,
    fn_stack: Vec<FnCtx>,
    next_block_id: u32,
    next_synth_id: u32,
    diagnostics: Vec<Diagnostic>,
    /// Levels from the `@module.lints.<name>` of each file.
    module_lints: HashMap<(FileId, String), LintLevel>,
    /// Levels from `@lints.<name>` on the top-level declaration being lowered.
    item_lints: HashMap<String, LintLevel>,
    /// What the type checker decided; empty on the first run.
    facts: Facts,
    /// The functions that take implicit arguments.
    fn_takes: HashMap<FnId, Takes>,
    /// The names that evidence uses.
    evidence_names: HashSet<String>,
    /// Whether this is the run that looks for names that don't resolve. The prelude has none.
    names_only: bool,
    names: Names,
}

/// `x` for `(x: Int)`.
fn without_type(mut p: &Pat) -> &Pat {
    while let PatKind::Typed { pat, .. } = &p.kind {
        p = pat;
    }
    p
}

/// Whether everything made with the constructor `id` passes the test `tag`.
fn allows(tag: &IrTypeTag, id: CtorId) -> bool {
    match tag {
        IrTypeTag::Any => true,
        IrTypeTag::Ctor(c) => *c == id,
        IrTypeTag::Union(tags) => tags.iter().any(|t| allows(t, id)),
        _ => false,
    }
}

impl Lowerer {
    /// What `show` prints for a constructor: its name without the module.
    fn shown_ctors(ctors: Vec<IrCtor>) -> Vec<IrCtor> {
        ctors.into_iter().map(|c| IrCtor { name: declared_name(&c.name).to_string(), ..c }).collect()
    }

    fn new(facts: Facts, names: Names) -> Self {
        let constructors = prelude_ctors();
        let mut ctor_names = HashMap::new();
        for c in &constructors {
            ctor_names.insert(c.name.clone(), c.id);
        }

        let mut type_tags = HashMap::new();
        type_tags.insert("Int".into(), IrTypeTag::Int);
        type_tags.insert("I64".into(), IrTypeTag::Int);
        type_tags.insert("Float".into(), IrTypeTag::Float);
        type_tags.insert("F64".into(), IrTypeTag::Float);
        type_tags.insert("Number".into(), IrTypeTag::Number);
        type_tags.insert("Bool".into(), IrTypeTag::Bool);
        type_tags.insert("True".into(), IrTypeTag::BoolLit(true));
        type_tags.insert("False".into(), IrTypeTag::BoolLit(false));
        type_tags.insert("String".into(), IrTypeTag::String);
        type_tags.insert("Atom".into(), IrTypeTag::Atom);
        type_tags.insert("List".into(), IrTypeTag::List);
        let int = |name: &str| (name.to_string(), false, IrTypeTag::Int);
        type_tags.insert("Range".into(), IrTypeTag::Module(vec![int("first"), int("last")]));
        type_tags.insert("Any".into(), IrTypeTag::Any);
        type_tags.insert(
            "Option".into(),
            IrTypeTag::Union(vec![IrTypeTag::Ctor(CTOR_SOME), IrTypeTag::Ctor(CTOR_NONE)]),
        );
        type_tags.insert(
            "Result".into(),
            IrTypeTag::Union(vec![IrTypeTag::Ctor(CTOR_OK), IrTypeTag::Ctor(CTOR_ERR)]),
        );
        type_tags.insert(
            "ControlFlow".into(),
            IrTypeTag::Union(vec![
                IrTypeTag::Ctor(CTOR_CONTINUE),
                IrTypeTag::Ctor(CTOR_BREAK),
            ]),
        );
        type_tags.insert(
            "Ordering".into(),
            IrTypeTag::Union(vec![
                IrTypeTag::Ctor(CTOR_LESS),
                IrTypeTag::Ctor(CTOR_EQUAL),
                IrTypeTag::Ctor(CTOR_GREATER),
            ]),
        );
        for c in &constructors {
            type_tags.insert(c.name.clone(), IrTypeTag::Ctor(c.id));
        }

        Self {
            constructors,
            ctor_names,
            ctor_spans: HashMap::new(),
            type_tags,
            type_aliases: HashMap::new(),
            sums: HashMap::new(),
            functions: Vec::new(),
            globals: Vec::new(),
            global_names: HashMap::new(),
            global_spans: HashMap::new(),
            main_fn: None,
            tests: Vec::new(),
            expects: Vec::new(),
            fn_stack: Vec::new(),
            next_block_id: 0,
            next_synth_id: 0,
            diagnostics: Vec::new(),
            module_lints: HashMap::new(),
            item_lints: HashMap::new(),
            evidence_names: facts.evidence.values().flatten().flat_map(|e| e.names()).map(str::to_string).collect(),
            names_only: false,
            fn_takes: HashMap::new(),
            facts,
            names,
        }
    }

    /// Reads `lints.<name> = $level` attributes (after any `module.` prefix has been
    /// stripped by the caller). Unknown lints and levels are errors, so typos don't
    /// silently do nothing.
    fn read_lint_attrs<'a>(
        &mut self,
        attrs: impl Iterator<Item = (&'a [Ident], &'a Attr)>,
    ) -> HashMap<String, LintLevel> {
        let mut levels = HashMap::new();
        for (path, attr) in attrs {
            if path.len() != 2 || path[0].name != "lints" {
                continue;
            }
            let name = &path[1];
            if !LINTS.iter().any(|(n, _)| *n == name.name) {
                let known: Vec<&str> = LINTS.iter().map(|(n, _)| *n).collect();
                let mut diag = Diagnostic::error(
                    "$unknownLint",
                    format!("unknown lint `{}`", name.name),
                    name.span,
                )
                .with_label("no lint has this name");
                if let Some(best) = closest_match(&name.name, known.iter().copied()) {
                    diag = diag.with_suggestion(name.span, best, format!("a lint with a similar name exists: `{best}`"));
                } else {
                    diag = diag.with_note(format!("known lints: {}", known.join(", ")));
                }
                self.emit_diag(diag);
                continue;
            }
            let level = match attr.value.as_ref().map(|v| &v.kind) {
                Some(ExprKind::Atom(a)) if a == "allow" => LintLevel::Allow,
                Some(ExprKind::Atom(a)) if a == "warn" => LintLevel::Warn,
                Some(ExprKind::Atom(a)) if a == "deny" => LintLevel::Deny,
                _ => {
                    let span = attr.value.as_ref().map(|v| v.span).unwrap_or(attr.span);
                    self.emit_diag(
                        Diagnostic::error(
                            "$invalidLintLevel",
                            format!("invalid level for lint `{}`", name.name),
                            span,
                        )
                        .with_label("expected `$allow`, `$warn` or `$deny`"),
                    );
                    continue;
                }
            };
            levels.insert(name.name.clone(), level);
        }
        levels
    }

    /// Reports `diag` as the lint `name` at its effective level: the declaration's
    /// `@lints`, else the file's `@module.lints`, else the lint's default.
    fn lint(&mut self, name: &str, mut diag: Diagnostic) {
        let default = LINTS
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, l)| *l)
            .unwrap_or(LintLevel::Warn);
        let explicit = self.item_lints.get(name).or(self.module_lints.get(&(diag.span.file, name.to_string()))).copied();
        let level = explicit.unwrap_or(default);
        diag.severity = match level {
            LintLevel::Allow => return,
            LintLevel::Warn => Severity::Warning,
            LintLevel::Deny => Severity::Error,
        };
        if explicit.is_none() {
            diag = diag.with_note(format!(
                "`{name}` is on by default; turn it off with `@lints.{name} = $allow`"
            ));
        }
        self.emit_diag(diag);
    }

    /// Source text for a pattern that spells a type (`Shape`, `List Int`, `geo.Shape`).
    fn type_pat_text(pat: &Pat) -> String {
        match &pat.kind {
            PatKind::Ctor { path, args } => {
                let mut out = path.iter().map(|i| i.name.as_str()).collect::<Vec<_>>().join(".");
                for a in args {
                    let t = Self::type_pat_text(a);
                    if matches!(&a.kind, PatKind::Ctor { args, .. } if !args.is_empty()) {
                        out.push_str(&format!(" ({t})"));
                    } else {
                        out.push(' ');
                        out.push_str(&t);
                    }
                }
                out
            }
            PatKind::Unit => "()".into(),
            _ => "_".into(),
        }
    }

    fn fresh_block(&mut self) -> BlockId {
        let id = BlockId(self.next_block_id);
        self.next_block_id += 1;
        id
    }

    fn fresh_name(&mut self, prefix: &str) -> String {
        let id = self.next_synth_id;
        self.next_synth_id += 1;
        format!("__{prefix}_{id}")
    }

    fn error(&mut self, code: &str, msg: impl Into<String>, span: Span) {
        self.diagnostics.push(Diagnostic::error(code, msg, span));
    }

    fn emit_diag(&mut self, diag: Diagnostic) {
        self.diagnostics.push(diag);
    }

    /// Whether `name` names a type usable in a runtime type test.
    fn is_type_name(&self, name: &str) -> bool {
        matches!(name, "Nullable" | "Fallible" | "Status")
            || self.type_tags.contains_key(name)
            || self.type_aliases.contains_key(name)
    }

    /// Reads a pattern made only of PascalCase names (`List Int`, `Option (List Int)`)
    /// as the type it spells. Anything with a binder, literal or wildcard is not a type.
    fn pat_as_type(pat: &Pat) -> Option<TypeExpr> {
        match &pat.kind {
            PatKind::Ctor { path, args } => {
                let args = args.iter().map(Self::pat_as_type).collect::<Option<Vec<_>>>()?;
                Some(TypeExpr {
                    kind: TypeKind::Named {
                        path: path.clone(),
                        args,
                    },
                    span: pat.span,
                })
            }
            PatKind::Unit => Some(TypeExpr {
                kind: TypeKind::Unit,
                span: pat.span,
            }),
            _ => None,
        }
    }

    /// `Shape as s` tests a type and binds the value; the canonical spelling is the
    /// typed binder `(s: Shape)`. `as` is for naming a value you also destructure.
    fn check_as_type_test(&mut self, pat: &Pat, inner: &Pat, name: &Ident) {
        let PatKind::Ctor { path, .. } = &inner.kind else {
            return;
        };
        let Some(head) = path.last() else { return };
        if self.ctor_names.contains_key(&head.name)
            || head.name == "True"
            || head.name == "False"
            || !self.is_type_name(&head.name)
            || Self::pat_as_type(inner).is_none()
        {
            return;
        }
        let ty = Self::type_pat_text(inner);
        let diag = Diagnostic::warning(
            "$asTypeTest",
            format!("use a typed binder to bind a value of type `{ty}`"),
            pat.span,
        )
        .with_label(format!("tests the type `{ty}` and names the value `{}`", name.name))
        .with_suggestion(
            pat.span,
            format!("({}: {ty})", name.name),
            "write it as a typed binder",
        )
        .with_note("`as` names a value you also take apart, as in `Some x as whole`");
        self.lint("as_type_test", diag);
    }

    fn emit_unbound_ctor(&mut self, name: &str, name_span: Span, in_pattern: bool) {
        let mut candidates: Vec<&str> = self.ctor_names.keys().map(String::as_str).collect();
        candidates.push("True");
        candidates.push("False");
        if in_pattern {
            candidates.extend(self.type_tags.keys().map(String::as_str));
            candidates.extend(self.type_aliases.keys().map(String::as_str));
        }
        let suggestion = self.names.suggest(name, name_span, candidates).map(str::to_string);

        let headline = if in_pattern {
            format!("unknown constructor `{name}` in pattern")
        } else {
            format!("unknown constructor `{name}`")
        };
        let mut diag = Diagnostic::error("$unboundConstructor", headline, name_span)
            .with_label("not found in this scope");

        if let Some(best) = suggestion {
            if let Some(&cid) = self.ctor_names.get(&best) {
                if let Some(&decl_span) = self.ctor_spans.get(&cid) {
                    diag = diag.with_secondary(
                        decl_span,
                        format!("a constructor with a similar name (`{best}`) is declared here"),
                    );
                }
            }
            diag = diag.with_suggestion(name_span, best.clone(), format!("did you mean `{best}`?"));
        } else if in_pattern {
            let lower = name.to_ascii_lowercase();
            diag = diag.with_suggestion(
                name_span,
                lower.clone(),
                format!("if you meant to bind a variable, use a lowercase name `{lower}`"),
            );
        }

        if in_pattern {
            diag = diag.with_note(
                "identifiers starting with an uppercase letter are always constructors or types; only lowercase names can bind variables in patterns",
            );
        }
        self.emit_diag(diag);
    }

    fn emit_ctor_arity(
        &mut self,
        name: &str,
        ctor_id: CtorId,
        expected: usize,
        got: usize,
        span: Span,
        in_expr: bool,
    ) {
        let mut diag = Diagnostic::error(
            "$arityMismatch",
            format!("constructor `{name}` expects {expected} argument(s), got {got}"),
            span,
        )
        .with_label(format!("expected {expected} argument(s), found {got}"));

        if let Some(&decl_span) = self.ctor_spans.get(&ctor_id) {
            diag = diag.with_secondary(
                decl_span,
                format!("`{name}` is declared here with {expected} parameter(s)"),
            );
        }
        if in_expr && got < expected {
            diag = diag.with_help(format!(
                "to partially apply `{name}`, fill omitted positions with `_` (Milo calls are n-ary, never curried)"
            ));
        }
        if !in_expr && got == 0 && expected > 0 {
            let holes = vec!["_"; expected].join(" ");
            diag = diag
                .with_suggestion(
                    span,
                    format!("{name} {holes}"),
                    format!("to match any `{name}`, use `_` for its payload"),
                )
                .with_note(
                    "a bare PascalCase pattern is a type test only when no constructor has that name",
                );
        }
        self.emit_diag(diag);
    }

    fn emit_unbound_name(&mut self, name: &str, span: Span) {
        let mut candidates: Vec<String> = Vec::new();
        for ctx in &self.fn_stack {
            for scope in &ctx.scopes {
                candidates.extend(scope.keys().cloned());
            }
            candidates.extend(ctx.siblings.iter().map(|(n, _)| n.clone()));
            for (cap, _) in &ctx.captures {
                candidates.push(cap.clone());
            }
        }
        candidates.extend(self.global_names.keys().cloned());
        candidates.extend(milo_syntax::prelude_values());

        let mut diag = Diagnostic::error("$unboundName", format!("unbound name `{name}`"), span)
            .with_label("not found in this scope");

        if let Some(note) = unbound_note(&shown_name(name)) {
            diag = diag.with_note(note);
        } else if let Some(best) = self.names.suggest(name, span, candidates.iter().map(String::as_str)).map(str::to_string) {
            if let Some(&gspan) = self.global_spans.get(&best) {
                diag = diag.with_secondary(gspan, format!("similarly named `{best}` is defined here"));
            }
            diag = diag.with_suggestion(span, best.clone(), format!("did you mean `{best}`?"));
        } else {
            // Check if the user wrote a constructor name in lowercase (e.g. `some`, `none`, `circle`)
            let mut ctor_cands: Vec<&str> = self.ctor_names.keys().map(String::as_str).collect();
            ctor_cands.push("True");
            ctor_cands.push("False");
            if let Some(best_ctor) = self.names.suggest(name, span, ctor_cands).map(str::to_string) {
                if let Some(&cid) = self.ctor_names.get(&best_ctor) {
                    if let Some(&cspan) = self.ctor_spans.get(&cid) {
                        diag = diag.with_secondary(cspan, format!("constructor `{best_ctor}` is declared here"));
                    }
                }
                diag = diag
                    .with_suggestion(
                        span,
                        best_ctor.clone(),
                        format!("did you mean constructor `{best_ctor}`?"),
                    )
                    .with_note("constructors in Milo are always PascalCase");
            }
        }

        self.emit_diag(diag);
    }

    fn register_ctor(&mut self, decl: &CtorDecl) -> CtorId {
        let name = &decl.name.name;
        let arity = decl.params.len() as u16;
        if name == "True" || name == "False" {
            if arity != 0 {
                let diag = Diagnostic::error(
                    "$duplicateConstructor",
                    format!("built-in constructor `{name}` has arity 0, cannot redeclare with arity {arity}"),
                    decl.span,
                )
                .with_label(format!("redeclared with arity {arity}"))
                .with_help("`True` and `False` are prelude nullary constructors; choose a different name");
                self.emit_diag(diag);
            }
            return CTOR_NIL; // sentinel; True/False lower as Bool
        }
        if let Some(&existing_id) = self.ctor_names.get(name) {
            let existing = &self.constructors[existing_id.0 as usize];
            if existing.is_prelude && existing.arity == arity {
                return existing_id;
            }
            let existing_arity = existing.arity;
            let mut diag = Diagnostic::error(
                "$duplicateConstructor",
                format!(
                    "constructor `{name}` is already declared (existing arity {existing_arity}, new arity {arity})"
                ),
                decl.name.span,
            )
            .with_label(format!("redeclared here with arity {arity}"));
            if let Some(&prev_span) = self.ctor_spans.get(&existing_id) {
                diag = diag.with_secondary(
                    prev_span,
                    format!("previous declaration of `{name}` here (arity {existing_arity})"),
                );
            }
            diag = diag.with_help(
                "each constructor has one name and one fixed arity; rename one of them or keep a single declaration",
            );
            self.emit_diag(diag);
            return existing_id;
        }
        let id = CtorId(self.constructors.len() as u32);
        self.constructors.push(IrCtor {
            id,
            name: name.clone(),
            arity,
            is_prelude: false,
        });
        self.ctor_names.insert(name.clone(), id);
        self.ctor_spans.insert(id, decl.name.span);
        self.type_tags.insert(name.clone(), IrTypeTag::Ctor(id));
        id
    }

    fn register_type_item(&mut self, item: &Item) {
        match &item.kind {
            ItemKind::QuickEnum { name, params, variants } => {
                let mut variant_tags = Vec::new();
                for v in variants {
                    if v.name.name == "True" {
                        variant_tags.push(IrTypeTag::BoolLit(true));
                    } else if v.name.name == "False" {
                        variant_tags.push(IrTypeTag::BoolLit(false));
                    } else {
                        let cid = self.register_ctor(v);
                        variant_tags.push(IrTypeTag::Ctor(cid));
                    }
                }
                if name.name != "Bool" && name.name != "List" {
                    let payload = |v: &CtorDecl| {
                        let written = |p: &CtorParam| match p {
                            CtorParam::Type(ty) | CtorParam::Named { ty, .. } => Some(ty.clone()),
                            CtorParam::Untyped(_) => None,
                        };
                        v.params.iter().map(written).collect()
                    };
                    let shape = SumShape {
                        params: params.iter().map(|p| p.name.name.clone()).collect(),
                        variants: variant_tags
                            .iter()
                            .zip(variants)
                            .map(|(tag, v)| SumVariant { tag: tag.clone(), payload: payload(v) })
                            .collect(),
                    };
                    self.sums.insert(name.name.clone(), shape);
                    let tag = if variant_tags.len() == 1 {
                        variant_tags.pop().unwrap()
                    } else {
                        IrTypeTag::Union(variant_tags)
                    };
                    self.type_tags.insert(name.name.clone(), tag);
                }
            }
            ItemKind::CtorHead(decl) => {
                self.register_ctor(decl);
            }
            ItemKind::TypeDef { name, params, body } => {
                let params = params.iter().map(|p| p.name.name.clone()).collect();
                self.type_aliases.insert(name.name.clone(), (params, body.clone()));
            }
            _ => {}
        }
    }

    fn lower_file(&mut self, file: &File) {
        for a in file.module_attrs.iter().filter(|a| a.path.first().is_some_and(|p| p.name == "module")) {
            let levels = self.read_lint_attrs([(&a.path[1..], a)].into_iter());
            self.module_lints.extend(levels.into_iter().map(|(name, level)| ((a.span.file, name), level)));
        }

        // Pass 0: register all top-level constructors & type definitions
        for item in &file.items {
            self.register_type_item(item);
        }

        self.require_definitions(&file.items.iter().collect::<Vec<_>>());

        // Pass 1: group top-level function clauses & register all globals
        struct TopGroup<'a> {
            slot: u16,
            name: String,
            is_fn: bool,
            clauses: Vec<(&'a Item, &'a Def)>,
        }
        let mut groups: Vec<TopGroup<'_>> = Vec::new();
        let mut patterns: Vec<(&Item, &Def, &Pat, TopPattern)> = Vec::new();

        for item in &file.items {
            let ItemKind::Def(def) = &item.kind else {
                continue;
            };
            let ident = match &def.lhs {
                DefLhs::Name(ident) if self.facts.unused.contains(&ident.name) => continue,
                DefLhs::Name(ident) => ident,
                DefLhs::Pat(pat) => {
                    patterns.push((item, def, pat, self.register_top_pattern(item, pat)));
                    continue;
                }
            };

            let is_fn = self.is_fn(def);

            // Check if this is a consecutive clause of the immediately preceding function
            if is_fn {
                if let Some(last) = groups.last_mut() {
                    if last.is_fn && last.name == ident.name && !def.params.is_empty() {
                        let expected_arity = last.clauses[0].1.params.len();
                        if def.params.len() != expected_arity {
                            let first_span = last.clauses[0].0.span;
                            let diag = Diagnostic::error(
                                "$arityMismatch",
                                format!(
                                    "clause for `{}` has {} parameter(s), expected {}",
                                    ident.name,
                                    def.params.len(),
                                    expected_arity
                                ),
                                item.span,
                            )
                            .with_label(format!(
                                "expected {expected_arity} parameter(s), found {}",
                                def.params.len()
                            ))
                            .with_secondary(
                                first_span,
                                format!(
                                    "first clause of `{}` has {expected_arity} parameter(s)",
                                    ident.name
                                ),
                            );
                            self.emit_diag(diag);
                        } else {
                            last.clauses.push((item, def));
                        }
                        continue;
                    }
                }
            }

            if self.global_names.contains_key(&ident.name) {
                self.report_duplicate_global(ident, is_fn);
                continue;
            }

            let slot = self.globals.len() as u16;
            let takes = self.takes_of_def(def);
            let fn_id = if is_fn {
                let id = FnId(self.functions.len() as u32);
                self.note_takes(id, takes);
                self.functions.push(IrFn {
                    id,
                    name: ident.name.clone(),
                    arity: (takes.implicit + takes.params) as u16,
                    num_locals: 0,
                    body: IrExpr {
                        kind: IrExprKind::Unit,
                        span: item.span,
                    },
                    span: item.span,
                });
                Some(id)
            } else {
                None
            };

            self.global_names.insert(ident.name.clone(), slot);
            if let Some(key) = self.evidence_key(ident) {
                self.global_names.insert(key, slot);
            }
            self.global_spans.insert(ident.name.clone(), ident.span);
            self.globals.push(IrGlobal {
                slot,
                name: ident.name.clone(),
                is_fn,
                init: None,
                fn_id,
                native: native_of(item, def),
                span: item.span,
            });
            groups.push(TopGroup {
                slot,
                name: ident.name.clone(),
                is_fn,
                clauses: vec![(item, def)],
            });
        }

        // Pass 2: lower each top-level group
        for (item, def, pat, top) in patterns {
            self.lower_top_pattern(item, def, pat, top);
        }
        for group in groups {
            let (first_item, first_def) = group.clauses[0];
            if self.names_only && is_prelude(first_item.span.file) {
                continue;
            }
            let item_attrs: Vec<(&[Ident], &Attr)> =
                first_item.attrs.iter().map(|a| (a.path.as_slice(), a)).collect();
            self.item_lints = self.read_lint_attrs(item_attrs.into_iter());
            let is_test = first_item
                .attrs
                .iter()
                .any(|a| a.path.len() == 1 && a.path[0].name == "test");
            let expect_expr = first_item
                .attrs
                .iter()
                .find(|a| a.path.len() == 1 && a.path[0].name == "expect")
                .and_then(|a| a.value.clone());

            if group.is_fn {
                let fn_id = self.globals[group.slot as usize].fn_id.unwrap();
                let clauses: Vec<(&Def, Span)> = group.clauses.iter().map(|(it, d)| (*d, it.span)).collect();
                let clauses = self.clauses_of(&clauses);
                let (num_locals, body, _) = self.lower_fn_clauses(Vec::new(), Vec::new(), &clauses);
                self.functions[fn_id.0 as usize].num_locals = num_locals;
                self.functions[fn_id.0 as usize].body = body;
                let ends = group.name == "main" || is_test;
                let fn_id = if ends { self.with_message(fn_id, group.slot, &group.name, first_def) } else { fn_id };

                if group.name == "main" {
                    self.main_fn = Some(fn_id);
                }
                if is_test {
                    self.tests.push(IrTest {
                        name: group.name.clone(),
                        fn_id,
                        span: first_item.span,
                    });
                }
            } else {
                // Value binding: evaluate in a temporary root context (never sees itself!)
                self.fn_stack.push(FnCtx::for_value());
                let own = if let DefLhs::Name(id) = &first_def.lhs { std::slice::from_ref(id) } else { &[] };
                let init = self.lower_expr_excluding(&first_def.body, Some(own), false);
                self.fn_stack.pop();
                self.globals[group.slot as usize].init = Some(init);

                if let Some(exp_ast) = expect_expr {
                    self.fn_stack.push(FnCtx::for_value());
                    let expected = self.lower_expr(&exp_ast, false);
                    self.fn_stack.pop();
                    self.expects.push(IrExpect {
                        name: group.name.clone(),
                        actual_global: group.slot,
                        expected,
                        span: first_item.span,
                    });
                }
            }
        }
    }

    fn report_duplicate_global(&mut self, ident: &Ident, is_fn: bool) {
        let mut diag = Diagnostic::error(
            "$duplicateDefinition",
            format!("duplicate top-level definition `{}`", ident.name),
            ident.span,
        )
        .with_label("redefined here");
        if let Some(&prev_span) = self.global_spans.get(&ident.name) {
            diag = diag.with_secondary(prev_span, format!("previous definition of `{}` here", ident.name));
        }
        if is_fn {
            diag = diag.with_help("to define a multi-clause function, place all clauses consecutively");
        }
        self.emit_diag(diag);
    }

    fn add_value_global(&mut self, name: String, span: Span) -> u16 {
        let slot = self.globals.len() as u16;
        self.globals.push(IrGlobal { slot, name, is_fn: false, init: None, fn_id: None, native: None, span });
        slot
    }

    /// Makes a global for each name in `(a, b) := …`. Unless there is exactly one, another
    /// global holds all of them, so the right side is evaluated once.
    fn register_top_pattern(&mut self, item: &Item, pat: &Pat) -> TopPattern {
        let names = bound_idents(pat);
        let all = (names.len() != 1).then(|| {
            let shown: Vec<&str> = names.iter().map(|id| id.name.as_str()).collect();
            let shown = if shown.is_empty() { "_".to_string() } else { shown.join(", ") };
            self.add_value_global(shown, item.span)
        });
        let mut slots = Vec::new();
        for id in &names {
            let slot = self.add_value_global(id.name.clone(), id.span);
            slots.push(slot);
            if self.global_names.contains_key(&id.name) {
                self.report_duplicate_global(id, false);
                continue;
            }
            self.global_names.insert(id.name.clone(), slot);
            self.global_spans.insert(id.name.clone(), id.span);
        }
        for a in item.attrs.iter().filter(|a| a.is("expect") || a.is("test")) {
            let name = &a.path[0].name;
            self.emit_diag(
                Diagnostic::error("$misplacedAttribute", format!("`@{name}` needs a definition with one name"), a.span)
                    .with_label("this checks a single binding")
                    .with_secondary(pat.span, "but this is a pattern")
                    .with_help("give the value a name, and check that"),
            );
        }
        TopPattern { all, slots }
    }

    fn lower_top_pattern(&mut self, item: &Item, def: &Def, pat: &Pat, top: TopPattern) {
        let item_attrs: Vec<(&[Ident], &Attr)> = item.attrs.iter().map(|a| (a.path.as_slice(), a)).collect();
        self.item_lints = self.read_lint_attrs(item_attrs.into_iter());
        self.fn_stack.push(FnCtx::for_value());
        let value = self.lower_expr_excluding(&def.body, Some(&bound_idents(pat)), false);
        let value = self.lower_destructured(pat, value, item.span);
        self.fn_stack.pop();
        let Some(all) = top.all else {
            self.globals[top.slots[0] as usize].init = Some(value);
            return;
        };
        self.globals[all as usize].init = Some(value);
        for (index, slot) in top.slots.into_iter().enumerate() {
            let span = self.globals[slot as usize].span;
            let tuple = Box::new(IrExprKind::Global(all).at(span));
            self.globals[slot as usize].init = Some(IrExprKind::TupleGet { tuple, index: index as u16 }.at(span));
        }
    }

    /// What `pat` binds when it takes `value` apart: the one name's value, or a tuple with
    /// one for each of `bound_idents`.
    fn lower_destructured(&mut self, pat: &Pat, value: IrExpr, span: Span) -> IrExpr {
        self.fn_stack.last_mut().expect("inside a context").scopes.push(HashMap::new());
        let ir_pat = self.lower_pat(pat, None);
        let ctx = self.fn_stack.last_mut().expect("still there");
        let mut bound: Vec<IrExpr> = bound_idents(pat)
            .iter()
            .filter_map(|id| Some(IrExprKind::Local(ctx.lookup_local(&id.name)?).at(id.span)))
            .collect();
        ctx.scopes.pop();
        let body = match bound.len() {
            0 => IrExprKind::Unit.at(span),
            1 => bound.remove(0),
            _ => IrExprKind::Tuple(bound).at(span),
        };
        let branches = vec![IrBranch { pat: ir_pat, guard: None, body, span }];
        IrExprKind::Case { scrutinee: Box::new(value), branches, pass_through: false }.at(span)
    }

    fn is_simple_irrefutable_param(pat: &Pat) -> bool {
        match &pat.kind {
            PatKind::Wild | PatKind::Bind(_) | PatKind::Unit => true,
            PatKind::Typed { pat: inner, .. } => Self::is_simple_irrefutable_param(inner),
            PatKind::Tuple(elems) => elems.iter().all(Self::is_simple_irrefutable_param),
            _ => false,
        }
    }

    fn emit_tuple_destructure(
        &mut self,
        tup_slot: u16,
        elems: &[Pat],
        span: Span,
        stmts: &mut Vec<IrStmt>,
    ) {
        for (i, elem) in elems.iter().enumerate() {
            let elem_expr = IrExpr {
                kind: IrExprKind::TupleGet {
                    tuple: Box::new(IrExpr {
                        kind: IrExprKind::Local(tup_slot),
                        span,
                    }),
                    index: i as u16,
                },
                span: elem.span,
            };
            self.bind_simple_pattern(elem, elem_expr, stmts);
        }
    }

    fn bind_simple_pattern(&mut self, pat: &Pat, value: IrExpr, stmts: &mut Vec<IrStmt>) {
        match &pat.kind {
            PatKind::Wild | PatKind::Unit => {
                stmts.push(IrStmt::Expr(value));
            }
            PatKind::Bind(name) => {
                let slot = self
                    .fn_stack
                    .last_mut()
                    .unwrap()
                    .alloc_local(Some(name.clone()));
                stmts.push(IrStmt::StoreLocal { slot, value });
            }
            PatKind::Typed { pat: inner, .. } => {
                self.bind_simple_pattern(inner, value, stmts);
            }
            PatKind::Tuple(elems) => {
                let tup_slot = self.fn_stack.last_mut().unwrap().alloc_local(None);
                stmts.push(IrStmt::StoreLocal {
                    slot: tup_slot,
                    value,
                });
                self.emit_tuple_destructure(tup_slot, elems, pat.span, stmts);
            }
            _ => {
                stmts.push(IrStmt::Expr(value));
            }
        }
    }

    // ---- Patterns & Runtime Type Tags ---------------------------------------

    /// The run-time test for a type. It costs no more than the type is long: a type that
    /// contains itself is only told apart by its constructors. When that isn't enough, the
    /// type checker has already reported `$deepTypeTest`.
    fn lower_type_tag(&mut self, ty: &TypeExpr) -> IrTypeTag {
        self.type_tag(ty, &HashMap::new(), &mut HashSet::new())
    }

    /// `env` holds the tests for the type parameters in scope.
    fn type_tag(
        &mut self,
        ty: &TypeExpr,
        env: &HashMap<String, IrTypeTag>,
        visiting: &mut HashSet<String>,
    ) -> IrTypeTag {
        if let Some(known) = self.facts.tests.get(&ty.span).cloned() {
            return self.type_tag(&known, &HashMap::new(), visiting);
        }
        match &ty.kind {
            TypeKind::Unit => IrTypeTag::Unit,
            TypeKind::Atom(a) => IrTypeTag::AtomLit(a.clone()),
            TypeKind::IntLit(n) => IrTypeTag::IntLit(*n),
            TypeKind::FloatLit(x) => IrTypeTag::FloatLit(*x),
            TypeKind::StringLit(s) => IrTypeTag::StringLit(s.clone()),
            TypeKind::Tuple(ts) => IrTypeTag::Tuple(self.type_tags_of(ts, env, visiting)),
            TypeKind::Union(ts) => {
                let mut flat = Vec::new();
                for tag in self.type_tags_of(ts, env, visiting) {
                    match tag {
                        IrTypeTag::Union(inner) => flat.extend(inner),
                        other => flat.push(other),
                    }
                }
                IrTypeTag::Union(flat)
            }
            TypeKind::Inter(ts) => IrTypeTag::All(self.type_tags_of(ts, env, visiting)),
            TypeKind::Diff(a, b) => {
                let a = self.type_tag(a, env, visiting);
                let b = self.type_tag(b, env, visiting);
                IrTypeTag::All(vec![a, IrTypeTag::Not(Box::new(b))])
            }
            TypeKind::Fn { .. } => IrTypeTag::Fn,
            TypeKind::Named { path, args } => {
                let inner = ty.behind_pure();
                if !std::ptr::eq(inner, ty) {
                    return self.type_tag(inner, env, visiting);
                }
                let name = path.last().map(|i| i.name.as_str()).unwrap_or("");
                if path.len() > 1 {
                    // `counter.Counter`: the type checker knows what it is.
                    let args = self.type_tags_of(args, env, visiting);
                    let Some(PathFact::Type { params, body }) = self.facts.paths.get(&path_span(path)).cloned() else {
                        return IrTypeTag::Any;
                    };
                    let env = params.into_iter().zip(args).collect();
                    return self.type_tag(&body, &env, visiting);
                }
                if let Some(tag) = env.get(name) {
                    // `F Int`: the type checker says what it is, in `facts.tests`.
                    return if args.is_empty() { tag.clone() } else { IrTypeTag::Any };
                }
                let args = self.type_tags_of(args, env, visiting);
                self.named_type_tag(name, args, ty.span, visiting)
            }
            TypeKind::Sig(members) => {
                // Its own types: one that only the module knows can't be tested.
                let mut env = env.clone();
                for m in members {
                    match &m.kind {
                        SigMemberKind::TypeMember { name, params, ty } => {
                            let mut inner = env.clone();
                            inner.extend(params.iter().map(|p| (p.name.name.clone(), IrTypeTag::Any)));
                            let tag = self.type_tag(ty, &inner, visiting);
                            env.insert(name.name.clone(), tag);
                        }
                        SigMemberKind::Value { name, .. } if name.name.starts_with(char::is_uppercase) => {
                            env.insert(name.name.clone(), IrTypeTag::Any);
                        }
                        _ => {}
                    }
                }
                let env = &env;
                let mut fields = Vec::new();
                for m in members {
                    if let SigMemberKind::Value { name, optional, ty } = &m.kind {
                        if name.name.starts_with(char::is_uppercase) {
                            continue;
                        }
                        fields.push((name.name.clone(), *optional, self.type_tag(ty, env, visiting)));
                    }
                }
                IrTypeTag::Module(fields)
            }
            TypeKind::Var { .. } | TypeKind::Error => IrTypeTag::Any,
        }
    }

    fn type_tags_of(
        &mut self,
        ts: &[TypeExpr],
        env: &HashMap<String, IrTypeTag>,
        visiting: &mut HashSet<String>,
    ) -> Vec<IrTypeTag> {
        ts.iter().map(|t| self.type_tag(t, env, visiting)).collect()
    }

    fn named_type_tag(
        &mut self,
        name: &str,
        args: Vec<IrTypeTag>,
        span: Span,
        visiting: &mut HashSet<String>,
    ) -> IrTypeTag {
        // Prelude types with parameters.
        match (name, &args[..]) {
            ("Nullable", [t]) => return IrTypeTag::Union(vec![t.clone(), IrTypeTag::Ctor(CTOR_NONE)]),
            ("Fallible", [t, e]) => return IrTypeTag::Union(vec![t.clone(), ctor_tag(CTOR_ERR, vec![e.clone()])]),
            ("Status", [e]) => return IrTypeTag::Union(vec![IrTypeTag::Unit, ctor_tag(CTOR_ERR, vec![e.clone()])]),
            ("Option", [t]) => {
                return IrTypeTag::Union(vec![ctor_tag(CTOR_SOME, vec![t.clone()]), IrTypeTag::Ctor(CTOR_NONE)]);
            }
            ("Result", [t, e]) => {
                return IrTypeTag::Union(vec![ctor_tag(CTOR_OK, vec![t.clone()]), ctor_tag(CTOR_ERR, vec![e.clone()])]);
            }
            ("ControlFlow", [b, c]) => {
                return IrTypeTag::Union(vec![ctor_tag(CTOR_CONTINUE, vec![c.clone()]), ctor_tag(CTOR_BREAK, vec![b.clone()])]);
            }
            _ => {}
        }
        if let Some(sum) = self.sums.get(name).cloned() {
            if !args.is_empty() && sum.params.len() == args.len() && !self.is_recursive_type(name) {
                return self.sum_tag(&sum, args, visiting);
            }
        }
        if let Some(tag) = self.type_tags.get(name).cloned() {
            return match tag {
                IrTypeTag::Ctor(id) if self.constructors[id.0 as usize].arity as usize == args.len() => {
                    ctor_tag(id, args)
                }
                tag => tag,
            };
        }
        if let Some((params, body)) = self.type_aliases.get(name).cloned() {
            if !visiting.insert(name.to_string()) {
                return IrTypeTag::Any;
            }
            let env = params.into_iter().zip(args).collect();
            let tag = self.type_tag(&body, &env, visiting);
            visiting.remove(name);
            return tag;
        }
        let mut type_cands: Vec<&str> = self.type_tags.keys().map(String::as_str).collect();
        type_cands.extend(self.type_aliases.keys().map(String::as_str));
        let mut diag = Diagnostic::error(
            "$unknownType",
            format!("unknown type `{name}` in runtime type test"),
            span,
        )
        .with_label("not found in this scope");
        if let Some(best) = self.names.suggest(name, span, type_cands).map(str::to_string) {
            diag = diag.with_suggestion(span, best.clone(), format!("did you mean `{best}`?"));
        }
        self.emit_diag(diag);
        IrTypeTag::Any
    }

    /// Only payloads that mention a parameter are checked: the constructor fixes the others.
    fn sum_tag(&mut self, sum: &SumShape, args: Vec<IrTypeTag>, visiting: &mut HashSet<String>) -> IrTypeTag {
        let env: HashMap<String, IrTypeTag> = sum.params.iter().cloned().zip(args).collect();
        let mut tags = Vec::new();
        for v in &sum.variants {
            let IrTypeTag::Ctor(id) = v.tag else {
                tags.push(v.tag.clone());
                continue;
            };
            let mut payload = Vec::new();
            for ty in &v.payload {
                let mut names = Vec::new();
                if let Some(ty) = ty {
                    mentioned_types(ty, &mut names);
                }
                payload.push(match ty {
                    Some(ty) if names.iter().any(|n| env.contains_key(*n)) => self.type_tag(ty, &env, visiting),
                    _ => IrTypeTag::Any,
                });
            }
            tags.push(ctor_tag(id, payload));
        }
        if tags.len() == 1 { tags.remove(0) } else { IrTypeTag::Union(tags) }
    }

    /// Whether a value of this type can contain another one.
    fn is_recursive_type(&self, name: &str) -> bool {
        let mut stack = vec![name];
        let mut seen = HashSet::new();
        while let Some(n) = stack.pop() {
            let mut found = Vec::new();
            if let Some(sum) = self.sums.get(n) {
                sum.variants.iter().flat_map(|v| v.payload.iter().flatten()).for_each(|t| mentioned_types(t, &mut found));
            } else if let Some((_, body)) = self.type_aliases.get(n) {
                mentioned_types(body, &mut found);
            }
            if found.contains(&name) {
                return true;
            }
            stack.extend(found.into_iter().filter(|f| seen.insert(*f)));
        }
        false
    }

    fn lower_pat(
        &mut self,
        pat: &Pat,
        or_reuse: Option<&mut OrNames>,
    ) -> IrPat {
        match &pat.kind {
            PatKind::Wild => IrPat::Wild,
            PatKind::Unit => IrPat::Unit,
            PatKind::Int(n) => IrPat::Int(*n),
            PatKind::Float(x) => IrPat::Float(*x),
            PatKind::String(s) => IrPat::String(s.clone()),
            PatKind::Atom(a) => IrPat::Atom(a.clone()),
            PatKind::Bind(name) => {
                let slot = self.bind_pat_var(name, pat.span, or_reuse);
                IrPat::Bind(slot)
            }
            PatKind::Tuple(elems) => {
                let mut ir_elems = Vec::with_capacity(elems.len());
                match or_reuse {
                    Some(state) => {
                        for e in elems {
                            ir_elems.push(self.lower_pat(e, Some(state)));
                        }
                    }
                    None => {
                        for e in elems {
                            ir_elems.push(self.lower_pat(e, None));
                        }
                    }
                }
                IrPat::Tuple(ir_elems)
            }
            PatKind::List { items, rest } => {
                let mut ir_items = Vec::with_capacity(items.len());
                let ir_rest = match or_reuse {
                    Some(state) => {
                        for it in items {
                            ir_items.push(self.lower_pat(it, Some(state)));
                        }
                        match rest {
                            Some(r) => self.lower_pat(r, Some(state)),
                            None => IrPat::Ctor {
                                ctor_id: CTOR_NIL,
                                args: Vec::new(),
                            },
                        }
                    }
                    None => {
                        for it in items {
                            ir_items.push(self.lower_pat(it, None));
                        }
                        match rest {
                            Some(r) => self.lower_pat(r, None),
                            None => IrPat::Ctor {
                                ctor_id: CTOR_NIL,
                                args: Vec::new(),
                            },
                        }
                    }
                };
                let mut acc = ir_rest;
                for item in ir_items.into_iter().rev() {
                    acc = IrPat::Ctor {
                        ctor_id: CTOR_CONS,
                        args: vec![item, acc],
                    };
                }
                acc
            }
            PatKind::Ctor { path, args } => {
                let name_ident = path.last();
                let mut name = name_ident.map(|i| i.name.as_str()).unwrap_or("");
                let name_span = name_ident.map(|i| i.span).unwrap_or(pat.span);
                let fact = if path.len() > 1 { self.facts.paths.get(&path_span(path)).cloned() } else { None };
                match &fact {
                    Some(PathFact::Ctor(global)) => name = global,
                    Some(PathFact::Type { .. }) => {
                        let tag = Self::pat_as_type(pat).map_or(IrTypeTag::Any, |ty| self.lower_type_tag(&ty));
                        return IrPat::TypeTest { pat: Box::new(IrPat::Wild), tag };
                    }
                    // The type checker finds out what it is, or reports that it's nothing.
                    None if path.len() > 1 => {
                        let mut or_reuse = or_reuse;
                        for a in args {
                            self.lower_pat(a, or_reuse.as_deref_mut());
                        }
                        return IrPat::Wild;
                    }
                    None => {}
                }
                if name == "True" || name == "False" {
                    if !args.is_empty() {
                        let diag = Diagnostic::error(
                            "$arityMismatch",
                            format!("constructor `{name}` expects 0 arguments, got {}", args.len()),
                            pat.span,
                        )
                        .with_label(format!("expected 0 arguments, found {}", args.len()));
                        self.emit_diag(diag);
                    }
                    return IrPat::Bool(name == "True");
                }
                let Some(&ctor_id) = self.ctor_names.get(name) else {
                    // A plain type is a pattern too: `| Int =>` is `| (_: Int) =>`,
                    // and `| List Int =>` is `| (_: List Int) =>`. Constructors win
                    // over types, so `| Some =>` stays an arity error.
                    if self.is_type_name(name) {
                        if let Some(ty) = Self::pat_as_type(pat) {
                            let tag = self.lower_type_tag(&ty);
                            return IrPat::TypeTest {
                                pat: Box::new(IrPat::Wild),
                                tag,
                            };
                        }
                    }
                    self.emit_unbound_ctor(name, name_span, true);
                    // Still bind argument sub-patterns so the branch body doesn't emit cascading `$unboundName` errors.
                    match or_reuse {
                        Some(state) => {
                            for a in args {
                                self.lower_pat(a, Some(state));
                            }
                        }
                        None => {
                            for a in args {
                                self.lower_pat(a, None);
                            }
                        }
                    }
                    return IrPat::Wild;
                };
                let expected = self.constructors[ctor_id.0 as usize].arity as usize;
                if args.len() != expected {
                    self.emit_ctor_arity(name, ctor_id, expected, args.len(), pat.span, false);
                }
                let mut ir_args = Vec::with_capacity(args.len());
                match or_reuse {
                    Some(state) => {
                        for a in args {
                            ir_args.push(self.lower_pat(a, Some(state)));
                        }
                    }
                    None => {
                        for a in args {
                            ir_args.push(self.lower_pat(a, None));
                        }
                    }
                }
                IrPat::Ctor {
                    ctor_id,
                    args: ir_args,
                }
            }
            PatKind::Typed { pat: inner, ty } => {
                let ir_inner = self.lower_pat(inner, or_reuse);
                let tag = self.lower_type_tag(ty);
                match &ir_inner {
                    // The constructor says it already.
                    IrPat::Ctor { ctor_id, .. } if allows(&tag, *ctor_id) => ir_inner,
                    _ => IrPat::TypeTest { pat: Box::new(ir_inner), tag },
                }
            }
            PatKind::Range {
                inclusive,
                start,
                end,
            } => {
                let s = self.lower_expr(start, false);
                let e = self.lower_expr(end, false);
                IrPat::Range {
                    inclusive: *inclusive,
                    start: Box::new(s),
                    end: Box::new(e),
                }
            }
            PatKind::As { pat: inner, name } => {
                self.check_as_type_test(pat, inner, name);
                let (ir_inner, slot) = match or_reuse {
                    Some(state) => {
                        let inner_p = self.lower_pat(inner, Some(state));
                        let s = self.bind_pat_var(&name.name, name.span, Some(state));
                        (inner_p, s)
                    }
                    None => {
                        let inner_p = self.lower_pat(inner, None);
                        let s = self.bind_pat_var(&name.name, name.span, None);
                        (inner_p, s)
                    }
                };
                IrPat::As {
                    pat: Box::new(ir_inner),
                    slot,
                }
            }
            PatKind::Or(alts) => {
                if alts.is_empty() {
                    return IrPat::Wild;
                }
                if let Some(outer_state) = or_reuse {
                    // Nested Or inside an outer Or: delegate directly
                    let mut ir_alts = Vec::with_capacity(alts.len());
                    for a in alts {
                        ir_alts.push(self.lower_pat(a, Some(outer_state)));
                    }
                    return IrPat::Or(ir_alts);
                }
                // Top-level Or: first alt defines slots, subsequent alts must bind the exact same names
                let mut state: OrNames = (HashMap::new(), true, HashSet::new());
                let mut ir_alts = Vec::with_capacity(alts.len());
                ir_alts.push(self.lower_pat(&alts[0], Some(&mut state)));

                let expected_names: HashSet<String> = state.0.keys().cloned().collect();
                let first_alt_span = alts[0].span;
                state.1 = false;
                for alt in &alts[1..] {
                    state.2.clear();
                    ir_alts.push(self.lower_pat(alt, Some(&mut state)));
                    if state.2 != expected_names {
                        let mut first_sorted: Vec<&str> =
                            expected_names.iter().map(String::as_str).collect();
                        first_sorted.sort_unstable();
                        let first_desc = if first_sorted.is_empty() {
                            "no variables".to_string()
                        } else {
                            first_sorted
                                .iter()
                                .map(|n| format!("`{n}`"))
                                .collect::<Vec<_>>()
                                .join(", ")
                        };
                        let diag = Diagnostic::error(
                            "$orPatternBindings",
                            "every alternative in an or-pattern must bind the same variables",
                            alt.span,
                        )
                        .with_label("binds a different set of variables")
                        .with_secondary(
                            first_alt_span,
                            format!("first alternative binds {first_desc}"),
                        )
                        .with_help(
                            "ensure every `|` alternative binds the exact same variable names, or replace unused binders with `_`",
                        );
                        self.emit_diag(diag);
                    }
                }
                // Expose bound slots in the current scope
                for (name, slot) in state.0 {
                    self.fn_stack.last_mut().unwrap().bind_existing(name, slot);
                }
                IrPat::Or(ir_alts)
            }
            PatKind::Module(fields) => self.lower_module_pat(fields, or_reuse),
            PatKind::Error => IrPat::Wild,
        }
    }

    fn lower_module_pat(&mut self, fields: &[ModulePatField], mut or_reuse: Option<&mut OrNames>) -> IrPat {
        let mut out = Vec::new();
        for (i, f) in fields.iter().enumerate() {
            if let Some(before) = fields[..i].iter().find(|g| g.name.name == f.name.name) {
                self.emit_diag(
                    Diagnostic::error("$duplicateDefinition", format!("this pattern names `{}` twice", f.name.name), f.name.span)
                        .with_label("named again here")
                        .with_secondary(before.name.span, "first named here"),
                );
                continue;
            }
            let tag = f.ty.as_ref().map(|t| self.lower_type_tag(t)).filter(|t| !matches!(t, IrTypeTag::Any));
            let kind = match &f.default {
                Some(d) => {
                    if f.optional {
                        self.report_optional_default(f, d);
                    }
                    // Inside an or-pattern, names aren't in scope until all of it is lowered.
                    let mut before = HashMap::new();
                    if let Some((slots, is_first, seen)) = or_reuse.as_deref() {
                        before.extend(slots.iter().filter(|(n, _)| *is_first || seen.contains(*n)).map(|(n, s)| (n.clone(), *s)));
                    }
                    let ctx = self.fn_stack.last_mut().expect("patterns are lowered inside a context");
                    ctx.scopes.push(before);
                    let value = self.lower_expr(&d.value, false);
                    self.fn_stack.last_mut().expect("still there").scopes.pop();
                    IrPatFieldKind::Default(value)
                }
                None if f.optional => IrPatFieldKind::Optional,
                None => IrPatFieldKind::Required,
            };
            let slot = self.bind_pat_var(&f.bind.name, f.name.span, or_reuse.as_deref_mut());
            out.push(IrPatField { name: f.name.name.clone(), slot, tag, kind });
        }
        IrPat::Module(out)
    }

    fn report_optional_default(&mut self, f: &ModulePatField, d: &FieldDefault) {
        let name = &f.name.name;
        let Some(ty) = &f.ty else { return };
        let mark = Span { start: f.name.span.end, end: ty.span.start, ..f.span };
        self.emit_diag(
            Diagnostic::error("$optionalWithDefault", format!("`{name}` has both `?` and a default"), mark)
                .with_label("`?` binds an `Option`, for a field with no default")
                .with_secondary(d.value.span, "but this is used when the field is absent")
                .with_suggestion(mark, ": ", "the default already lets callers leave it out"),
        );
    }

    fn bind_pat_var(
        &mut self,
        name: &str,
        span: Span,
        or_reuse: Option<&mut OrNames>,
    ) -> u16 {
        match or_reuse {
            None => self
                .fn_stack
                .last_mut()
                .unwrap()
                .alloc_local(Some(name.to_string())),
            Some((slots, is_first, seen)) => {
                if *is_first {
                    let slot = self.fn_stack.last_mut().unwrap().alloc_local(None);
                    slots.insert(name.to_string(), slot);
                    slot
                } else {
                    seen.insert(name.to_string());
                    if let Some(&slot) = slots.get(name) {
                        slot
                    } else {
                        self.error(
                            "$orPatternBindings",
                            format!("variable `{name}` is not bound in all alternatives of the or-pattern"),
                            span,
                        );
                        self.fn_stack.last_mut().unwrap().alloc_local(None)
                    }
                }
            }
        }
    }

    fn pat_has_binder(pat: &Pat) -> bool {
        match &pat.kind {
            PatKind::Bind(_) | PatKind::As { .. } => true,
            PatKind::Module(fields) => !fields.is_empty(),
            PatKind::Tuple(ps) | PatKind::Or(ps) => ps.iter().any(Self::pat_has_binder),
            PatKind::Ctor { args, .. } => args.iter().any(Self::pat_has_binder),
            PatKind::Typed { pat: inner, .. } => Self::pat_has_binder(inner),
            PatKind::List { items, rest } => {
                items.iter().any(Self::pat_has_binder)
                    || rest.as_ref().is_some_and(|r| Self::pat_has_binder(r))
            }
            _ => false,
        }
    }

    fn lower_branch(&mut self, branch: &Branch, is_tail: bool) -> IrBranch {
        self.fn_stack.last_mut().unwrap().scopes.push(HashMap::new());
        let base_pat = if branch.patterns.len() == 1 {
            self.lower_pat(&branch.patterns[0], None)
        } else {
            let synthetic = Pat {
                kind: PatKind::Or(branch.patterns.clone()),
                span: branch.span,
            };
            self.lower_pat(&synthetic, None)
        };
        let pat = if let Some(as_ident) = &branch.as_name {
            let slot = self
                .fn_stack
                .last_mut()
                .unwrap()
                .alloc_local(Some(as_ident.name.clone()));
            IrPat::As {
                pat: Box::new(base_pat),
                slot,
            }
        } else {
            base_pat
        };
        let guard = branch
            .guard
            .as_ref()
            .map(|g| self.lower_expr(g, false));
        let body = self.lower_expr(&branch.body, is_tail);
        self.fn_stack.last_mut().unwrap().scopes.pop();
        IrBranch {
            pat,
            guard,
            body,
            span: branch.span,
        }
    }

    // ---- Expressions --------------------------------------------------------

    fn lower_expr(&mut self, expr: &Expr, is_tail: bool) -> IrExpr {
        self.lower_expr_excluding(expr, None, is_tail)
    }

    fn lower_expr_excluding(
        &mut self,
        expr: &Expr,
        exclude_self_global: Option<&[Ident]>,
        is_tail: bool,
    ) -> IrExpr {
        if let Some(lowered) = self.lower_receiving(expr, exclude_self_global) {
            return lowered;
        }
        // Handle partial application holes `_` on the nearest enclosing application or binary op
        if self.contains_direct_hole(expr) {
            return self.lower_hole_expression(expr);
        }

        match &expr.kind {
            ExprKind::Int(n) => IrExpr {
                kind: IrExprKind::Int(*n),
                span: expr.span,
            },
            ExprKind::Float(x) => IrExpr {
                kind: IrExprKind::Float(*x),
                span: expr.span,
            },
            ExprKind::Atom(a) => IrExpr {
                kind: IrExprKind::Atom(a.clone()),
                span: expr.span,
            },
            ExprKind::Unit => IrExpr {
                kind: IrExprKind::Unit,
                span: expr.span,
            },
            ExprKind::String(parts) => self.lower_string_parts(parts, expr.span),
            ExprKind::UpperIdent(name) => match name.as_str() {
                "True" => IrExpr {
                    kind: IrExprKind::Bool(true),
                    span: expr.span,
                },
                "False" => IrExpr {
                    kind: IrExprKind::Bool(false),
                    span: expr.span,
                },
                _ => {
                    if let Some(&ctor_id) = self.ctor_names.get(name) {
                        let arity = self.constructors[ctor_id.0 as usize].arity;
                        if arity == 0 {
                            IrExpr {
                                kind: IrExprKind::MakeCtor {
                                    ctor_id,
                                    args: Vec::new(),
                                },
                                span: expr.span,
                            }
                        } else {
                            IrExpr {
                                kind: IrExprKind::CtorFn(ctor_id),
                                span: expr.span,
                            }
                        }
                    } else {
                        self.emit_unbound_ctor(name, expr.span, false);
                        IrExpr {
                            kind: IrExprKind::Unit,
                            span: expr.span,
                        }
                    }
                }
            },
            ExprKind::Ident(name) => {
                if exclude_self_global.is_some_and(|own| own.iter().any(|id| id.name == *name)) {
                    let mut diag = Diagnostic::error(
                        "$selfReferentialValue",
                        format!("value binding `{name}` cannot refer to itself"),
                        expr.span,
                    )
                    .with_label(format!("references `{name}` while initializing it"))
                    .with_note(
                        "value bindings never see themselves; only function bindings may recurse",
                    )
                    .with_help(
                        "to shadow an outer variable, bind it inside a block `( ... )`; to recurse, add a parameter to make it a function",
                    );
                    if let Some(&decl_span) = self.global_spans.get(name) {
                        diag = diag.with_secondary(
                            decl_span,
                            format!("value binding `{name}` is declared here"),
                        );
                    }
                    self.emit_diag(diag);
                    return IrExpr {
                        kind: IrExprKind::Unit,
                        span: expr.span,
                    };
                }
                self.lower_use(expr, None, exclude_self_global)
            }
            ExprKind::ImplicitApp { .. } => self.lower_use(expr, None, exclude_self_global),
            ExprKind::OpRef(op) => self.lower_op_ref(*op, expr.span),
            ExprKind::Paren(inner) => {
                self.lower_expr_excluding(inner, exclude_self_global, is_tail)
            }
            ExprKind::Ascribe { expr: inner, .. } => {
                self.lower_expr_excluding(inner, exclude_self_global, is_tail)
            }
            ExprKind::Tuple(items) => {
                let lowered = items
                    .iter()
                    .map(|e| self.lower_expr_excluding(e, exclude_self_global, false))
                    .collect();
                IrExpr {
                    kind: IrExprKind::Tuple(lowered),
                    span: expr.span,
                }
            }
            ExprKind::List { items, rest } => {
                let mut acc = match rest {
                    Some(r) => self.lower_expr_excluding(r, exclude_self_global, false),
                    None => IrExpr {
                        kind: IrExprKind::MakeCtor {
                            ctor_id: CTOR_NIL,
                            args: Vec::new(),
                        },
                        span: expr.span,
                    },
                };
                for item in items.iter().rev() {
                    let head = self.lower_expr_excluding(item, exclude_self_global, false);
                    acc = IrExpr {
                        kind: IrExprKind::MakeCtor {
                            ctor_id: CTOR_CONS,
                            args: vec![head, acc],
                        },
                        span: expr.span,
                    };
                }
                acc
            }
            ExprKind::Range {
                inclusive,
                start,
                end,
            } => {
                let s = self.lower_expr_excluding(start, exclude_self_global, false);
                let e = self.lower_expr_excluding(end, exclude_self_global, false);
                IrExpr {
                    kind: IrExprKind::Range {
                        inclusive: *inclusive,
                        start: Box::new(s),
                        end: Box::new(e),
                    },
                    span: expr.span,
                }
            }
            ExprKind::For { pat, source, body } => {
                let ir_source = self.lower_expr_excluding(source, exclude_self_global, false);
                self.fn_stack.last_mut().unwrap().scopes.push(HashMap::new());
                let ir_pat = self.lower_pat(pat, None);
                let ir_body = self.lower_expr_excluding(body, exclude_self_global, false);
                // The first error stops the loop and becomes its value.
                let id = self.fresh_block();
                let ir_body = self.lower_loose(ir_body, id, body.span);
                self.fn_stack.last_mut().unwrap().scopes.pop();
                if let Some(module) = self.operator_module(expr.span) {
                    return self.loop_with(module, ir_source, ir_pat, ir_body, id, source.span, expr.span);
                }
                let looped = IrExprKind::For {
                    pat: ir_pat,
                    source: Box::new(ir_source),
                    body: Box::new(ir_body),
                }
                .at(expr.span);
                IrExprKind::Block { id, stmts: Vec::new(), result: Box::new(looped) }.at(expr.span)
            }
            ExprKind::Case {
                scrutinee,
                branches,
            } => {
                let s = self.lower_expr_excluding(scrutinee, exclude_self_global, false);
                let bs = branches
                    .iter()
                    .map(|b| self.lower_branch(b, is_tail))
                    .collect();
                IrExpr {
                    kind: IrExprKind::Case {
                        scrutinee: Box::new(s),
                        branches: bs,
                        pass_through: false,
                    },
                    span: expr.span,
                }
            }
            ExprKind::With {
                scrutinee,
                branches,
            } => {
                let s = self.lower_expr_excluding(scrutinee, exclude_self_global, false);
                let bs = branches
                    .iter()
                    .map(|b| self.lower_branch(b, is_tail))
                    .collect();
                IrExpr {
                    kind: IrExprKind::Case {
                        scrutinee: Box::new(s),
                        branches: bs,
                        pass_through: true,
                    },
                    span: expr.span,
                }
            }
            ExprKind::Is {
                expr: val_expr,
                target,
            } => self.lower_standalone_is(val_expr, target, expr.span, exclude_self_global),
            ExprKind::Postfix { op, expr: inner } => {
                self.lower_postfix(*op, inner, expr.span, exclude_self_global)
            }
            ExprKind::Unary { op, expr: inner } => {
                let u = match op {
                    UnaryOp::Neg => IrUnaryOp::Neg,
                    UnaryOp::Not => IrUnaryOp::Not,
                };
                let e = self.lower_expr_excluding(inner, exclude_self_global, false);
                if *op == UnaryOp::Neg {
                    if let Some(module) = self.operator_module(expr.span) {
                        return self.combine_with(module, "neg", vec![e], is_tail, expr.span);
                    }
                }
                IrExpr {
                    kind: IrExprKind::Unary {
                        op: u,
                        expr: Box::new(e),
                    },
                    span: expr.span,
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                self.lower_binary(*op, lhs, rhs, expr.span, exclude_self_global, is_tail)
            }
            ExprKind::If {
                cond,
                then_branch,
                else_branch,
            } => {
                if Self::cond_has_is(cond) {
                    return self.lower_if_with_is(
                        cond,
                        then_branch,
                        else_branch.as_deref(),
                        expr.span,
                        exclude_self_global,
                        is_tail,
                    );
                }
                let c = self.lower_expr_excluding(cond, exclude_self_global, false);
                let t = self.lower_expr_excluding(then_branch, exclude_self_global, is_tail);
                let e = match else_branch {
                    Some(eb) => self.lower_expr_excluding(eb, exclude_self_global, is_tail),
                    None => IrExpr {
                        kind: IrExprKind::Unit,
                        span: expr.span,
                    },
                };
                IrExpr {
                    kind: IrExprKind::If {
                        cond: Box::new(c),
                        then_branch: Box::new(t),
                        else_branch: Box::new(e),
                    },
                    span: expr.span,
                }
            }
            ExprKind::Block {
                stmts,
                trailing_semi,
            } => self.lower_block(stmts, *trailing_semi, expr.span, is_tail),
            ExprKind::App { callee, args } => {
                // Direct constructor construction `Some x`, `Rect 2.0 3.0`
                if let ExprKind::UpperIdent(name) = &callee.kind {
                    if let Some(&ctor_id) = self.ctor_names.get(name) {
                        let expected = self.constructors[ctor_id.0 as usize].arity as usize;
                        if args.len() != expected {
                            self.emit_ctor_arity(
                                name,
                                ctor_id,
                                expected,
                                args.len(),
                                expr.span,
                                true,
                            );
                        }
                        let ir_args = args
                            .iter()
                            .map(|arg| self.lower_expr_excluding(arg, exclude_self_global, false))
                            .collect();
                        return IrExpr {
                            kind: IrExprKind::MakeCtor {
                                ctor_id,
                                args: ir_args,
                            },
                            span: expr.span,
                        };
                    }
                }
                // What takes implicit arguments takes them before the others.
                let taking = self.takes_implicitly(callee);
                let c = match taking {
                    true => None,
                    false => Some(self.lower_expr_excluding(callee, exclude_self_global, false)),
                };
                let mut a: Vec<IrExpr> = args
                    .iter()
                    .map(|arg| self.lower_expr_excluding(arg, exclude_self_global, false))
                    .collect();
                if self.facts.omitted.contains(&(expr.span, callee.span)) {
                    a.push(IrExprKind::MakeModule(Vec::new()).at(expr.span));
                }
                let call = |callee: IrExpr, args: Vec<IrExpr>, is_tail| {
                    IrExprKind::Call { callee: Box::new(callee), args, is_tail }.at(expr.span)
                };
                // The result may take some too.
                let evidence = self.evidence_at(expr);
                let is_tail = is_tail && evidence.is_none();
                let result = match c {
                    Some(c) => call(c, a, is_tail),
                    None => self.lower_use(callee, Some(Call { args: a, span: expr.span, is_tail }), exclude_self_global),
                };
                match evidence {
                    Some(evidence) => call(result, evidence, false),
                    None => result,
                }
            }
            ExprKind::Module { members } => self.lower_module(members, expr.span),
            ExprKind::Field { target, field } => {
                let module = Box::new(self.lower_expr_excluding(target, exclude_self_global, false));
                let value = IrExprKind::GetField { module, name: field.name.clone() }.at(expr.span);
                match self.evidence_at(expr) {
                    Some(args) => IrExprKind::Call { callee: Box::new(value), args, is_tail: false }.at(expr.span),
                    None => value,
                }
            }
            ExprKind::Lambda { implicits, params, body, .. } => {
                let value = self.lower_taking_lambda(implicits, params, body, expr.span);
                match self.evidence_at(expr) {
                    Some(args) => IrExprKind::Call { callee: Box::new(value), args, is_tail: false }.at(expr.span),
                    None => value,
                }
            }
            ExprKind::MultiLambda(branches) => self.lower_multi_lambda(branches, expr.span),
            ExprKind::Todo(msg) => {
                let m = msg
                    .as_ref()
                    .map(|e| Box::new(self.lower_expr_excluding(e, exclude_self_global, false)));
                IrExpr {
                    kind: IrExprKind::Todo(m),
                    span: expr.span,
                }
            }
            ExprKind::Hole => {
                let diag = Diagnostic::error(
                    "$misplacedHole",
                    "partial-application hole `_` must appear inside an application or operator",
                    expr.span,
                )
                .with_label("cannot use `_` as a standalone expression")
                .with_help(
                    "holes create a function from an enclosing call or operator (e.g. `add 1 _` or `_ * 2`)",
                );
                self.emit_diag(diag);
                IrExpr {
                    kind: IrExprKind::Unit,
                    span: expr.span,
                }
            }
            // Something was reported there.
            ExprKind::Error => IrExpr { kind: IrExprKind::Unit, span: expr.span },
            _ => {
                self.error(
                    "$unsupportedM2",
                    "this expression form is parsed cleanly, and execution arrives in M5",
                    expr.span,
                );
                IrExpr {
                    kind: IrExprKind::Unit,
                    span: expr.span,
                }
            }
        }
    }

    fn cond_has_is(cond: &Expr) -> bool {
        match &cond.kind {
            ExprKind::Is { .. } => true,
            ExprKind::Paren(inner) => Self::cond_has_is(inner),
            ExprKind::Binary {
                op: BinOp::And,
                lhs,
                rhs,
            } => Self::cond_has_is(lhs) || Self::cond_has_is(rhs),
            _ => false,
        }
    }

    fn lower_standalone_is(
        &mut self,
        val_expr: &Expr,
        target: &IsTarget,
        span: Span,
        exclude: Option<&[Ident]>,
    ) -> IrExpr {
        let scrutinee = self.lower_expr_excluding(val_expr, exclude, false);
        let ir_pat = match target {
            IsTarget::Type(ty) => {
                let tag = self.lower_type_tag(ty);
                IrPat::TypeTest {
                    pat: Box::new(IrPat::Wild),
                    tag,
                }
            }
            IsTarget::Pat(pat) => {
                if Self::pat_has_binder(pat) {
                    let diag = Diagnostic::error(
                        "$isBinderOutsideIf",
                        "pattern binders in `is` are only allowed in `if` conditions",
                        pat.span,
                    )
                    .with_label("pattern binder not allowed here")
                    .with_help(match &pat.kind {
                        PatKind::Module(_) => "test for a type (`x is { port: Int }`), or move the test into an `if` condition",
                        _ => "replace binders with `_` for a plain `Bool` check (e.g. `x is Some _`), or move the test into an `if` condition",
                    });
                    self.emit_diag(diag);
                }
                self.fn_stack.last_mut().unwrap().scopes.push(HashMap::new());
                let p = self.lower_pat(pat, None);
                self.fn_stack.last_mut().unwrap().scopes.pop();
                p
            }
        };
        IrExpr {
            kind: IrExprKind::Case {
                scrutinee: Box::new(scrutinee),
                branches: vec![
                    IrBranch {
                        pat: ir_pat,
                        guard: None,
                        body: IrExpr {
                            kind: IrExprKind::Bool(true),
                            span,
                        },
                        span,
                    },
                    IrBranch {
                        pat: IrPat::Wild,
                        guard: None,
                        body: IrExpr {
                            kind: IrExprKind::Bool(false),
                            span,
                        },
                        span,
                    },
                ],
                pass_through: false,
            },
            span,
        }
    }

    fn lower_if_with_is(
        &mut self,
        cond: &Expr,
        then_ast: &Expr,
        else_ast: Option<&Expr>,
        span: Span,
        exclude: Option<&[Ident]>,
        is_tail: bool,
    ) -> IrExpr {
        if let ExprKind::Paren(inner) = &cond.kind {
            return self.lower_if_with_is(inner, then_ast, else_ast, span, exclude, is_tail);
        }

        // Fast path: `(expr is target) and guard_bool` -> single Case with guard (no else duplication!)
        if let ExprKind::Binary {
            op: BinOp::And,
            lhs,
            rhs,
        } = &cond.kind
        {
            if let ExprKind::Is {
                expr: val_expr,
                target,
            } = &Self::unwrap_parens(lhs).kind
            {
                if !Self::cond_has_is(rhs) {
                    let scrutinee = self.lower_expr_excluding(val_expr, exclude, false);
                    self.fn_stack.last_mut().unwrap().scopes.push(HashMap::new());
                    let ir_pat = match target {
                        IsTarget::Pat(p) => self.lower_pat(p, None),
                        IsTarget::Type(ty) => {
                            let tag = self.lower_type_tag(ty);
                            IrPat::TypeTest {
                                pat: Box::new(IrPat::Wild),
                                tag,
                            }
                        }
                    };
                    let guard = self.lower_expr_excluding(rhs, exclude, false);
                    let then_ir = self.lower_expr_excluding(then_ast, exclude, is_tail);
                    self.fn_stack.last_mut().unwrap().scopes.pop();
                    let else_ir = match else_ast {
                        Some(eb) => self.lower_expr_excluding(eb, exclude, is_tail),
                        None => IrExpr {
                            kind: IrExprKind::Unit,
                            span,
                        },
                    };
                    return IrExpr {
                        kind: IrExprKind::Case {
                            scrutinee: Box::new(scrutinee),
                            branches: vec![
                                IrBranch {
                                    pat: ir_pat,
                                    guard: Some(guard),
                                    body: then_ir,
                                    span,
                                },
                                IrBranch {
                                    pat: IrPat::Wild,
                                    guard: None,
                                    body: else_ir,
                                    span,
                                },
                            ],
                            pass_through: false,
                        },
                        span,
                    };
                }
            }

            // General `c1 and c2`: nest inner `if c2 then T else E` inside `c1`'s then-branch
            let inner_if = Expr {
                kind: ExprKind::If {
                    cond: rhs.clone(),
                    then_branch: Box::new(then_ast.clone()),
                    else_branch: else_ast.map(|e| Box::new(e.clone())),
                },
                span,
            };
            return self.lower_if_with_is(lhs, &inner_if, else_ast, span, exclude, is_tail);
        }

        if let ExprKind::Is {
            expr: val_expr,
            target,
        } = &cond.kind
        {
            let scrutinee = self.lower_expr_excluding(val_expr, exclude, false);
            self.fn_stack.last_mut().unwrap().scopes.push(HashMap::new());
            let ir_pat = match target {
                IsTarget::Pat(p) => self.lower_pat(p, None),
                IsTarget::Type(ty) => {
                    let tag = self.lower_type_tag(ty);
                    IrPat::TypeTest {
                        pat: Box::new(IrPat::Wild),
                        tag,
                    }
                }
            };
            let then_ir = self.lower_expr_excluding(then_ast, exclude, is_tail);
            self.fn_stack.last_mut().unwrap().scopes.pop();
            let else_ir = match else_ast {
                Some(eb) => self.lower_expr_excluding(eb, exclude, is_tail),
                None => IrExpr {
                    kind: IrExprKind::Unit,
                    span,
                },
            };
            return IrExpr {
                kind: IrExprKind::Case {
                    scrutinee: Box::new(scrutinee),
                    branches: vec![
                        IrBranch {
                            pat: ir_pat,
                            guard: None,
                            body: then_ir,
                            span,
                        },
                        IrBranch {
                            pat: IrPat::Wild,
                            guard: None,
                            body: else_ir,
                            span,
                        },
                    ],
                    pass_through: false,
                },
                span,
            };
        }

        // Plain boolean condition reached inside `and` recursion
        let c = self.lower_expr_excluding(cond, exclude, false);
        let t = self.lower_expr_excluding(then_ast, exclude, is_tail);
        let e = match else_ast {
            Some(eb) => self.lower_expr_excluding(eb, exclude, is_tail),
            None => IrExpr {
                kind: IrExprKind::Unit,
                span,
            },
        };
        IrExpr {
            kind: IrExprKind::If {
                cond: Box::new(c),
                then_branch: Box::new(t),
                else_branch: Box::new(e),
            },
            span,
        }
    }

    fn unwrap_parens(mut expr: &Expr) -> &Expr {
        while let ExprKind::Paren(inner) = &expr.kind {
            expr = inner;
        }
        expr
    }

    fn lower_binary(
        &mut self,
        op: BinOp,
        lhs: &Expr,
        rhs: &Expr,
        span: Span,
        exclude: Option<&[Ident]>,
        is_tail: bool,
    ) -> IrExpr {
        match op {
            // Short-circuiting `and` / `or`
            BinOp::And => {
                let l = self.lower_expr_excluding(lhs, exclude, false);
                let r = self.lower_expr_excluding(rhs, exclude, is_tail);
                IrExpr {
                    kind: IrExprKind::If {
                        cond: Box::new(l),
                        then_branch: Box::new(r),
                        else_branch: Box::new(IrExpr {
                            kind: IrExprKind::Bool(false),
                            span,
                        }),
                    },
                    span,
                }
            }
            BinOp::Or => {
                let l = self.lower_expr_excluding(lhs, exclude, false);
                let r = self.lower_expr_excluding(rhs, exclude, is_tail);
                IrExpr {
                    kind: IrExprKind::If {
                        cond: Box::new(l),
                        then_branch: Box::new(IrExpr {
                            kind: IrExprKind::Bool(true),
                            span,
                        }),
                        else_branch: Box::new(r),
                    },
                    span,
                }
            }
            // Data-first pipe `x |> f a b` => `f x a b`, or fills first hole in `f a _` => `f a x`
            BinOp::PipeRight => self.desugar_pipe_right(lhs, rhs, span, is_tail),
            // Reverse pipe `f <| x` => `f x`
            BinOp::PipeLeft => {
                let desugared = Expr {
                    kind: ExprKind::App {
                        callee: Box::new(lhs.clone()),
                        args: vec![rhs.clone()],
                    },
                    span,
                };
                self.lower_expr(&desugared, is_tail)
            }
            // Composition `f >> g` => `\__x => g (f __x)`
            BinOp::ComposeRight => {
                let param = self.fresh_name("cmp");
                let var = Expr {
                    kind: ExprKind::Ident(param.clone()),
                    span,
                };
                let inner = Expr {
                    kind: ExprKind::App {
                        callee: Box::new(lhs.clone()),
                        args: vec![var],
                    },
                    span,
                };
                let outer = Expr {
                    kind: ExprKind::App {
                        callee: Box::new(rhs.clone()),
                        args: vec![inner],
                    },
                    span,
                };
                self.lower_lambda(
                    &[Pat {
                        kind: PatKind::Bind(param),
                        span,
                    }],
                    &outer,
                    span,
                )
            }
            BinOp::ComposeLeft => {
                let param = self.fresh_name("cmp");
                let var = Expr {
                    kind: ExprKind::Ident(param.clone()),
                    span,
                };
                let inner = Expr {
                    kind: ExprKind::App {
                        callee: Box::new(rhs.clone()),
                        args: vec![var],
                    },
                    span,
                };
                let outer = Expr {
                    kind: ExprKind::App {
                        callee: Box::new(lhs.clone()),
                        args: vec![inner],
                    },
                    span,
                };
                self.lower_lambda(
                    &[Pat {
                        kind: PatKind::Bind(param),
                        span,
                    }],
                    &outer,
                    span,
                )
            }
            BinOp::Coalesce => {
                let row = self.try_row("??", span);
                let l = self.lower_expr_excluding(lhs, exclude, false);
                let fallback = self.lower_expr_excluding(rhs, exclude, is_tail);
                self.split_try(l, row, |_, _| fallback, span)
            }
            _ => {
                let ir_op = match op {
                    BinOp::Add => IrBinOp::Add,
                    BinOp::Sub => IrBinOp::Sub,
                    BinOp::Mul => IrBinOp::Mul,
                    BinOp::Div => IrBinOp::Div,
                    BinOp::Rem => IrBinOp::Rem,
                    BinOp::Concat => IrBinOp::Concat,
                    BinOp::Eq => IrBinOp::Eq,
                    BinOp::Ne => IrBinOp::Ne,
                    BinOp::Lt => IrBinOp::Lt,
                    BinOp::Le => IrBinOp::Le,
                    BinOp::Gt => IrBinOp::Gt,
                    BinOp::Ge => IrBinOp::Ge,
                    _ => unreachable!(),
                };
                let l = self.lower_expr_excluding(lhs, exclude, false);
                let r = self.lower_expr_excluding(rhs, exclude, false);
                if matches!(op, BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge) {
                    if let Some(module) = self.operator_module(span) {
                        return self.compare_with(module, ir_op, vec![l, r], span);
                    }
                } else if let Some(module) = self.operator_module(span) {
                    let member = match op {
                        BinOp::Add => "add",
                        BinOp::Sub => "sub",
                        BinOp::Mul => "mul",
                        BinOp::Div => "div",
                        BinOp::Rem => "rem",
                        _ => "concat",
                    };
                    return self.combine_with(module, member, vec![l, r], is_tail, span);
                }
                IrExpr {
                    kind: IrExprKind::Binary {
                        op: ir_op,
                        lhs: Box::new(l),
                        rhs: Box::new(r),
                    },
                    span,
                }
            }
        }
    }

    fn desugar_pipe_right(&mut self, lhs: &Expr, rhs: &Expr, span: Span, is_tail: bool) -> IrExpr {
        match &rhs.kind {
            ExprKind::App { callee, args } => {
                if let Some(hole_idx) = args.iter().position(|a| matches!(a.kind, ExprKind::Hole)) {
                    let mut new_args = args.clone();
                    new_args[hole_idx] = lhs.clone();
                    let rebuilt = Expr {
                        kind: ExprKind::App {
                            callee: callee.clone(),
                            args: new_args,
                        },
                        span,
                    };
                    return self.lower_expr(&rebuilt, is_tail);
                }
                let mut new_args = Vec::with_capacity(args.len() + 1);
                new_args.push(lhs.clone());
                new_args.extend(args.iter().cloned());
                let rebuilt = Expr {
                    kind: ExprKind::App {
                        callee: callee.clone(),
                        args: new_args,
                    },
                    span,
                };
                self.lower_expr(&rebuilt, is_tail)
            }
            _ => {
                let rebuilt = Expr {
                    kind: ExprKind::App {
                        callee: Box::new(rhs.clone()),
                        args: vec![lhs.clone()],
                    },
                    span,
                };
                self.lower_expr(&rebuilt, is_tail)
            }
        }
    }

    fn contains_direct_hole(&self, expr: &Expr) -> bool {
        match &expr.kind {
            ExprKind::App { args, .. } => args.iter().any(|a| matches!(a.kind, ExprKind::Hole)),
            ExprKind::Binary { op, lhs, rhs }
                if !matches!(
                    op,
                    BinOp::PipeRight | BinOp::PipeLeft | BinOp::ComposeRight | BinOp::ComposeLeft
                ) =>
            {
                matches!(lhs.kind, ExprKind::Hole) || matches!(rhs.kind, ExprKind::Hole)
            }
            _ => false,
        }
    }

    fn lower_hole_expression(&mut self, expr: &Expr) -> IrExpr {
        let mut params = Vec::new();
        let replaced = match &expr.kind {
            ExprKind::App { callee, args } => {
                let mut new_args = Vec::with_capacity(args.len());
                for arg in args {
                    if matches!(arg.kind, ExprKind::Hole) {
                        let name = self.fresh_name("hole");
                        params.push(Pat {
                            kind: PatKind::Bind(name.clone()),
                            span: arg.span,
                        });
                        new_args.push(Expr {
                            kind: ExprKind::Ident(name),
                            span: arg.span,
                        });
                    } else {
                        new_args.push(arg.clone());
                    }
                }
                Expr {
                    kind: ExprKind::App {
                        callee: callee.clone(),
                        args: new_args,
                    },
                    span: expr.span,
                }
            }
            ExprKind::Binary { op, lhs, rhs } => {
                let new_lhs = if matches!(lhs.kind, ExprKind::Hole) {
                    let name = self.fresh_name("hole");
                    params.push(Pat {
                        kind: PatKind::Bind(name.clone()),
                        span: lhs.span,
                    });
                    Expr {
                        kind: ExprKind::Ident(name),
                        span: lhs.span,
                    }
                } else {
                    (**lhs).clone()
                };
                let new_rhs = if matches!(rhs.kind, ExprKind::Hole) {
                    let name = self.fresh_name("hole");
                    params.push(Pat {
                        kind: PatKind::Bind(name.clone()),
                        span: rhs.span,
                    });
                    Expr {
                        kind: ExprKind::Ident(name),
                        span: rhs.span,
                    }
                } else {
                    (**rhs).clone()
                };
                Expr {
                    kind: ExprKind::Binary {
                        op: *op,
                        lhs: Box::new(new_lhs),
                        rhs: Box::new(new_rhs),
                    },
                    span: expr.span,
                }
            }
            _ => unreachable!(),
        };
        self.lower_lambda(&params, &replaced, expr.span)
    }

    fn lower_op_ref(&mut self, op: BinOp, span: Span) -> IrExpr {
        let a = self.fresh_name("a");
        let b = self.fresh_name("b");
        // What the operator needs is for the whole of it, not for its operands.
        let of = Span { end: span.start, ..span };
        let body = Expr {
            kind: ExprKind::Binary {
                op,
                lhs: Box::new(Expr {
                    kind: ExprKind::Ident(a.clone()),
                    span: of,
                }),
                rhs: Box::new(Expr {
                    kind: ExprKind::Ident(b.clone()),
                    span: of,
                }),
            },
            span,
        };
        self.lower_lambda(
            &[
                Pat {
                    kind: PatKind::Bind(a),
                    span,
                },
                Pat {
                    kind: PatKind::Bind(b),
                    span,
                },
            ],
            &body,
            span,
        )
    }

    fn lower_string_parts(&mut self, parts: &[StrPart], span: Span) -> IrExpr {
        if parts.is_empty() {
            return IrExpr {
                kind: IrExprKind::String(String::new()),
                span,
            };
        }
        let mut ir_parts = Vec::with_capacity(parts.len());
        for part in parts {
            match part {
                StrPart::Text(s) => ir_parts.push(IrExpr {
                    kind: IrExprKind::String(s.clone()),
                    span,
                }),
                StrPart::Interp(e) => {
                    let lowered = self.lower_expr(e, false);
                    ir_parts.push(self.lower_shown(lowered, milo_types::interpolated(e)));
                }
            }
        }
        if ir_parts.len() == 1 {
            ir_parts.pop().unwrap()
        } else {
            IrExpr {
                kind: IrExprKind::ConcatAll(ir_parts),
                span,
            }
        }
    }

    fn wrap_show(&self, expr: IrExpr) -> IrExpr {
        let span = expr.span;
        IrExpr {
            kind: IrExprKind::Call {
                callee: Box::new(IrExpr {
                    kind: IrExprKind::Builtin(BuiltinId::Show),
                    span,
                }),
                args: vec![expr],
                is_tail: false,
            },
            span,
        }
    }

    /// `?` and `?!` leave a block or a function. A top-level value has neither around it.
    fn check_exit_target(&mut self, op: PostfixOp, span: Span) {
        let ctx = self.fn_stack.last().expect("expressions are lowered inside a context");
        let in_block = !ctx.block_stack.is_empty();
        let (sym, missing) = match op {
            PostfixOp::TryBlock if ctx.is_value && !in_block => ("?", "block or function"),
            PostfixOp::TryFn if ctx.is_value => ("?!", "function"),
            _ => return,
        };
        let op_span = Span { start: span.end - sym.len() as u32, ..span };
        let mut diag = Diagnostic::error(
            "$nothingToExit",
            format!("`{sym}` has no {missing} to exit here"),
            op_span,
        )
        .with_label("this is part of a top-level value");
        diag = if in_block {
            diag.with_suggestion(op_span, "?", "exit the enclosing block instead")
        } else {
            diag.with_suggestion(op_span, "!!", "stop the program on a failure")
                .with_help("`?? default` replaces the failure, and without an operator the value keeps it")
        };
        self.emit_diag(diag);
    }

    fn lower_postfix(
        &mut self,
        op: PostfixOp,
        inner: &Expr,
        span: Span,
        exclude: Option<&[Ident]>,
    ) -> IrExpr {
        self.check_exit_target(op, span);
        let sym = match op {
            PostfixOp::TryBlock => "?",
            PostfixOp::TryFn => "?!",
            PostfixOp::Unwrap => "!!",
        };
        let row = self.try_row(sym, span);
        let scrutinee = self.lower_expr_excluding(inner, exclude, false);
        let target = match op {
            PostfixOp::TryBlock => self.fn_stack.last().and_then(|ctx| ctx.block_stack.last().copied()),
            _ => None,
        };
        let on_failure = |this: &mut Self, failure: IrExpr| {
            if op != PostfixOp::Unwrap {
                return IrExprKind::EarlyReturn { target, value: Box::new(failure) }.at(span);
            }
            let (why, shown) = match this.operator_module(error_span(span)) {
                Some(module) => ("unwrap `!!` failed: ", this.message_of(module, failure, span)),
                None => ("unwrap `!!` failed on ", this.wrap_show(failure)),
            };
            let msg = IrExprKind::ConcatAll(vec![IrExprKind::String(why.into()).at(span), shown]).at(span);
            this.lower_panic(msg, unwrap_span(span), span)
        };
        self.split_try(scrutinee, row, on_failure, span)
    }

    /// How the operand of the operator at `span` splits, reporting one that can't fail.
    fn try_row(&mut self, sym: &str, span: Span) -> TryRow {
        let Some(fact) = self.facts.tries.get(&span).cloned() else { return TryRow::Fallible };
        if let Some(ty) = fact.useless {
            let diag = Diagnostic::warning("$uselessTry", format!("`{sym}` does nothing here"), span)
                .with_label(format!("this is `{ty}`, which can't fail"))
                .with_help(format!("remove the `{sym}`"));
            self.lint("useless_try", diag);
        }
        fact.row
    }

    /// `on_failure` with the failing value, or the unwrapped success.
    fn split_try(
        &mut self,
        operand: IrExpr,
        row: TryRow,
        on_failure: impl FnOnce(&mut Self, IrExpr) -> IrExpr,
        span: Span,
    ) -> IrExpr {
        let failing = self.fn_stack.last_mut().unwrap().alloc_local(None);
        let unwrapped = self.fn_stack.last_mut().unwrap().alloc_local(None);
        let branch = |pat: IrPat, body: IrExpr| IrBranch { pat, guard: None, body, span };
        let (failure, wrapper) = match row {
            TryRow::Module => {
                let split = match self.operator_module(span) {
                    Some(module) => self.combine_with(module, "split", vec![operand], false, span),
                    None => operand,
                };
                let failed = on_failure(self, IrExprKind::Local(failing).at(span));
                let of = |ctor: &str, slot| IrPat::Ctor { ctor_id: self.ctor_names[ctor], args: vec![IrPat::Bind(slot)] };
                let branches = vec![
                    branch(of("Break", failing), failed),
                    branch(of("Continue", unwrapped), IrExprKind::Local(unwrapped).at(span)),
                ];
                return IrExprKind::Case { scrutinee: Box::new(split), branches, pass_through: false }.at(span);
            }
            TryRow::Fallible => (IrPat::Ctor { ctor_id: CTOR_ERR, args: vec![IrPat::Wild] }, None),
            TryRow::Result => (IrPat::Ctor { ctor_id: CTOR_ERR, args: vec![IrPat::Wild] }, Some(CTOR_OK)),
            TryRow::Option => (IrPat::Ctor { ctor_id: CTOR_NONE, args: Vec::new() }, Some(CTOR_SOME)),
            TryRow::Nullable => (IrPat::Ctor { ctor_id: CTOR_NONE, args: Vec::new() }, None),
        };
        let failed = on_failure(self, IrExprKind::Local(failing).at(span));
        let success = match wrapper {
            Some(ctor_id) => IrPat::Ctor { ctor_id, args: vec![IrPat::Bind(unwrapped)] },
            None => IrPat::Bind(unwrapped),
        };
        let branches = vec![
            branch(IrPat::As { pat: Box::new(failure), slot: failing }, failed),
            branch(success, IrExprKind::Local(unwrapped).at(span)),
        ];
        IrExprKind::Case { scrutinee: Box::new(operand), branches, pass_through: false }.at(span)
    }

    /// A value that is dropped, unless it is an `Err` that leaves `target`.
    fn lower_loose(&mut self, value: IrExpr, target: BlockId, key: Span) -> IrExpr {
        let fact = self.facts.loose.get(&key).cloned();
        if let Some(ty) = fact.as_ref().and_then(|f| f.unused.as_ref()) {
            let diag = Diagnostic::warning("$unusedValue", "the value of this statement is dropped", key)
                .with_label(format!("this is `{ty}`"))
                .with_help("write `_ := …` to drop it on purpose");
            self.lint("unused_value", diag);
        }
        if !fact.is_none_or(|f| f.propagates) {
            return value;
        }
        let span = value.span;
        let slot = self.fn_stack.last_mut().unwrap().alloc_local(None);
        let err = IrPat::Ctor { ctor_id: CTOR_ERR, args: vec![IrPat::Wild] };
        let exit = IrExprKind::EarlyReturn { target: Some(target), value: Box::new(IrExprKind::Local(slot).at(span)) };
        let branch = |pat: IrPat, body: IrExpr| IrBranch { pat, guard: None, body, span };
        let branches = vec![
            branch(IrPat::As { pat: Box::new(err), slot }, exit.at(span)),
            branch(IrPat::Wild, IrExprKind::Unit.at(span)),
        ];
        IrExprKind::Case { scrutinee: Box::new(value), branches, pass_through: false }.at(span)
    }

    fn lower_block(
        &mut self,
        stmts: &[Stmt],
        trailing_semi: bool,
        span: Span,
        is_tail: bool,
    ) -> IrExpr {
        let items: Vec<&Item> = stmts.iter().filter_map(|s| if let Stmt::Item(item) = s { Some(item) } else { None }).collect();
        self.require_definitions(&items);
        let block_id = self.fresh_block();
        {
            let ctx = self.fn_stack.last_mut().unwrap();
            ctx.scopes.push(HashMap::new());
            ctx.block_stack.push(block_id);
        }
        let body = self.lower_block_slice(stmts, trailing_semi, span, is_tail);
        {
            let ctx = self.fn_stack.last_mut().unwrap();
            ctx.block_stack.pop();
            ctx.scopes.pop();
        }
        match body.kind {
            IrExprKind::Block { stmts, result, .. } => IrExpr {
                kind: IrExprKind::Block {
                    id: block_id,
                    stmts,
                    result,
                },
                span,
            },
            _ => IrExpr {
                kind: IrExprKind::Block {
                    id: block_id,
                    stmts: Vec::new(),
                    result: Box::new(body),
                },
                span,
            },
        }
    }

    fn lower_block_slice(
        &mut self,
        stmts: &[Stmt],
        trailing_semi: bool,
        span: Span,
        is_tail: bool,
    ) -> IrExpr {
        let block_id = self.fresh_block();
        let mut ir_stmts = Vec::new();
        let mut result = IrExpr {
            kind: IrExprKind::Unit,
            span,
        };

        let mut i = 0;
        while i < stmts.len() {
            let is_last = i + 1 == stmts.len();
            match &stmts[i] {
                Stmt::Item(item) => {
                    match &item.kind {
                        ItemKind::QuickEnum { .. }
                        | ItemKind::CtorHead(_)
                        | ItemKind::TypeDef { .. } => {
                            self.register_type_item(item);
                            i += 1;
                        }
                        ItemKind::Def(def) => {
                            if self.is_fn(def) {
                                // Group consecutive clauses of the same local function name
                                let name = match &def.lhs {
                                    DefLhs::Name(id) => id.name.clone(),
                                    _ => self.fresh_name("local_fn"),
                                };
                                let mut clauses: Vec<(&Def, Span)> = vec![(def, item.span)];
                                let mut j = i + 1;
                                while j < stmts.len() && !def.params.is_empty() {
                                    if let Stmt::Item(next_item) = &stmts[j] {
                                        if let ItemKind::Def(next_def) = &next_item.kind {
                                            if !next_def.params.is_empty() {
                                                if let DefLhs::Name(next_id) = &next_def.lhs {
                                                    if next_id.name == name {
                                                        if next_def.params.len() != def.params.len()
                                                        {
                                                            self.error(
                                                                "$arityMismatch",
                                                                format!(
                                                                    "clause for `{name}` has {} parameter(s), expected {}",
                                                                    next_def.params.len(),
                                                                    def.params.len()
                                                                ),
                                                                next_item.span,
                                                            );
                                                        } else {
                                                            clauses.push((next_def, next_item.span));
                                                        }
                                                        j += 1;
                                                        continue;
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    break;
                                }

                                let slot = self
                                    .fn_stack
                                    .last_mut()
                                    .unwrap()
                                    .alloc_local(def.is_function().then(|| name.clone()));
                                let takes = self.takes_of_def(def);
                                let key = if let DefLhs::Name(id) = &def.lhs { self.evidence_key(id) } else { None };
                                let ctx = self.fn_stack.last_mut().unwrap();
                                if takes.implicit > 0 {
                                    ctx.takes.insert(slot, takes);
                                }
                                if let Some(key) = &key {
                                    ctx.bind_existing(key.clone(), slot);
                                }
                                let clauses = self.clauses_of(&clauses);
                                let own = def.is_function().then(|| name.clone()).into_iter().chain(key).collect();
                                let closure = self.lower_closure_clauses(&name, own, &clauses, item.span);
                                if !def.is_function() {
                                    // Its body saw what had this name before.
                                    self.fn_stack.last_mut().unwrap().bind_existing(name.clone(), slot);
                                }
                                ir_stmts.push(IrStmt::StoreLocal {
                                    slot,
                                    value: closure,
                                });
                                i = j;
                            } else {
                                // Value binding: RHS reads OUTER scope (`x := x + 1` works!)
                                let rhs = self.lower_expr(&def.body, false);
                                match &def.lhs {
                                    DefLhs::Name(id) => {
                                        let slot = self
                                            .fn_stack
                                            .last_mut()
                                            .unwrap()
                                            .alloc_local(Some(id.name.clone()));
                                        if let Some(key) = self.evidence_key(id) {
                                            self.fn_stack.last_mut().unwrap().bind_existing(key, slot);
                                        }
                                        ir_stmts.push(IrStmt::StoreLocal { slot, value: rhs });
                                        i += 1;
                                    }
                                    DefLhs::Pat(pat) => {
                                        if Self::is_simple_irrefutable_param(pat) {
                                            self.bind_simple_pattern(pat, rhs, &mut ir_stmts);
                                            i += 1;
                                        } else {
                                            // General pattern destructuring (`Rect w h := r; ...`, `[h, ..t] := xs; ...`):
                                            // match against `rhs` and evaluate the rest of the block inside the branch!
                                            let ir_pat = self.lower_pat(pat, None);
                                            let rest = self.lower_block_slice(
                                                &stmts[i + 1..],
                                                trailing_semi,
                                                span,
                                                is_tail,
                                            );
                                            result = IrExpr {
                                                kind: IrExprKind::Case {
                                                    scrutinee: Box::new(rhs),
                                                    branches: vec![IrBranch {
                                                        pat: ir_pat,
                                                        guard: None,
                                                        body: rest,
                                                        span: item.span,
                                                    }],
                                                    pass_through: false,
                                                },
                                                span: item.span,
                                            };
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        _ => {
                            i += 1;
                        }
                    }
                }
                Stmt::Expr(e) => {
                    if is_last && !trailing_semi {
                        result = self.lower_expr(e, is_tail);
                    } else {
                        let lowered = self.lower_expr(e, false);
                        let block = *self.fn_stack.last().unwrap().block_stack.last().expect("inside the block");
                        let lowered = self.lower_loose(lowered, block, e.span);
                        ir_stmts.push(IrStmt::Expr(lowered));
                    }
                    i += 1;
                }
            }
        }

        if ir_stmts.is_empty() {
            return result;
        }
        IrExpr {
            kind: IrExprKind::Block {
                id: block_id,
                stmts: ir_stmts,
                result: Box::new(result),
            },
            span,
        }
    }

    fn lower_lambda(&mut self, params: &[Pat], body: &Expr, span: Span) -> IrExpr {
        let name = self.fresh_name("lambda");
        let clause = Clause { implicits: Vec::new(), params, body, span };
        self.lower_closure_clauses(&name, Vec::new(), &[clause], span)
    }

    fn lower_multi_lambda(&mut self, branches: &[Branch], span: Span) -> IrExpr {
        let name = self.fresh_name("lambda");
        let fn_id = FnId(self.functions.len() as u32);
        self.functions.push(IrFn {
            id: fn_id,
            name: name.clone(),
            arity: 1,
            num_locals: 0,
            body: IrExpr {
                kind: IrExprKind::Unit,
                span,
            },
            span,
        });

        self.fn_stack.push(FnCtx::new(Vec::new(), Vec::new()));
        let param_slot = self.fn_stack.last_mut().unwrap().alloc_local(None);
        let ir_branches = branches
            .iter()
            .map(|b| self.lower_branch(b, true))
            .collect();
        let ctx = self.fn_stack.pop().unwrap();

        let body = IrExpr {
            kind: IrExprKind::Case {
                scrutinee: Box::new(IrExpr {
                    kind: IrExprKind::Local(param_slot),
                    span,
                }),
                branches: ir_branches,
                pass_through: false,
            },
            span,
        };

        self.functions[fn_id.0 as usize].num_locals = ctx.next_local;
        self.functions[fn_id.0 as usize].body = body;
        IrExpr {
            kind: IrExprKind::MakeClosure { fn_id, captures: sources(ctx.captures) },
            span,
        }
    }

    fn lower_closure_clauses(
        &mut self,
        name: &str,
        own_names: Vec<String>,
        clauses: &[Clause<'_>],
        span: Span,
    ) -> IrExpr {
        let fn_id = FnId(self.functions.len() as u32);
        let takes = clauses[0].takes();
        self.note_takes(fn_id, takes);
        let arity = (takes.implicit + takes.params) as u16;
        self.functions.push(IrFn {
            id: fn_id,
            name: name.to_string(),
            arity,
            num_locals: 0,
            body: IrExpr {
                kind: IrExprKind::Unit,
                span,
            },
            span,
        });

        let siblings = own_names.into_iter().map(|n| (n, fn_id)).collect();
        let (num_locals, final_body, captures) = self.lower_fn_clauses(siblings, Vec::new(), clauses);

        self.functions[fn_id.0 as usize].num_locals = num_locals;
        self.functions[fn_id.0 as usize].body = final_body;

        IrExpr {
            kind: IrExprKind::MakeClosure { fn_id, captures: sources(captures) },
            span,
        }
    }

    /// Lowers the clauses of a function. `captures` are those that its siblings already
    /// have; returns them with its own added.
    fn lower_fn_clauses(
        &mut self,
        siblings: Vec<(String, FnId)>,
        captures: Vec<(String, CaptureSource)>,
        clauses: &[Clause<'_>],
    ) -> (u16, IrExpr, Vec<(String, CaptureSource)>) {
        if clauses.len() == 1
            && clauses[0]
                .params
                .iter()
                .all(Self::is_simple_irrefutable_param)
        {
            self.fn_stack.push(FnCtx::new(siblings, captures));
            for names in &clauses[0].implicits {
                let ctx = self.fn_stack.last_mut().unwrap();
                let slot = ctx.alloc_local(None);
                names.iter().for_each(|n| ctx.bind_existing(n.clone(), slot));
            }
            let mut prelude_stmts = Vec::new();
            // The arguments arrive in the first slots, so what is taken out of them comes after.
            let mut tuples = Vec::new();
            for pat in clauses[0].params {
                let inner = without_type(pat);
                let name = if let PatKind::Bind(n) = &inner.kind { Some(n.clone()) } else { None };
                let slot = self.fn_stack.last_mut().unwrap().alloc_local(name);
                if let PatKind::Tuple(elems) = &inner.kind {
                    tuples.push((slot, elems, pat.span));
                }
            }
            for (slot, elems, span) in tuples {
                self.emit_tuple_destructure(slot, elems, span, &mut prelude_stmts);
            }
            let lowered_body = self.lower_expr(clauses[0].body, true);
            let ctx = self.fn_stack.pop().unwrap();
            let final_body = if prelude_stmts.is_empty() {
                lowered_body
            } else {
                let s = lowered_body.span;
                IrExpr {
                    kind: IrExprKind::Block {
                        id: self.fresh_block(),
                        stmts: prelude_stmts,
                        result: Box::new(lowered_body),
                    },
                    span: s,
                }
            };
            return (ctx.next_local, final_body, ctx.captures);
        }

        self.fn_stack.push(FnCtx::new(siblings, captures));
        let implicit: Vec<u16> =
            clauses[0].implicits.iter().map(|_| self.fn_stack.last_mut().unwrap().alloc_local(None)).collect();
        let arity = clauses[0].params.len();
        let mut param_slots = Vec::with_capacity(arity);
        for _ in 0..arity {
            param_slots.push(self.fn_stack.last_mut().unwrap().alloc_local(None));
        }

        let span = clauses[0].span;
        let scrutinee = if arity == 1 {
            IrExpr {
                kind: IrExprKind::Local(param_slots[0]),
                span,
            }
        } else {
            IrExpr {
                kind: IrExprKind::Tuple(
                    param_slots
                        .iter()
                        .map(|&s| IrExpr {
                            kind: IrExprKind::Local(s),
                            span,
                        })
                        .collect(),
                ),
                span,
            }
        };

        let mut branches = Vec::with_capacity(clauses.len());
        for &Clause { ref implicits, params, body, span: cspan } in clauses {
            let ctx = self.fn_stack.last_mut().unwrap();
            ctx.scopes.push(HashMap::new());
            for (names, slot) in implicits.iter().zip(&implicit) {
                names.iter().for_each(|n| ctx.bind_existing(n.clone(), *slot));
            }
            // With one clause, the type of a parameter is the type of the argument. The checker has
            // seen to that, as it does for a parameter that is only a name.
            let parameter = |p| if clauses.len() == 1 { without_type(p) } else { p };
            let pat = if arity == 1 {
                self.lower_pat(parameter(&params[0]), None)
            } else {
                IrPat::Tuple(params.iter().map(|p| self.lower_pat(parameter(p), None)).collect())
            };
            let ir_body = self.lower_expr(body, true);
            self.fn_stack.last_mut().unwrap().scopes.pop();
            branches.push(IrBranch {
                pat,
                guard: None,
                body: ir_body,
                span: cspan,
            });
        }

        let ctx = self.fn_stack.pop().unwrap();
        let case_expr = IrExpr {
            kind: IrExprKind::Case {
                scrutinee: Box::new(scrutinee),
                branches,
                pass_through: false,
            },
            span,
        };
        (ctx.next_local, case_expr, ctx.captures)
    }

    fn resolve_ident(&mut self, name: &str, span: Span) -> IrExpr {
        // 1. Check current function locals, self-recursion name, & existing captures
        if let Some(ctx) = self.fn_stack.last() {
            if let Some(slot) = ctx.lookup_local(name) {
                return IrExpr {
                    kind: IrExprKind::Local(slot),
                    span,
                };
            }
            if let Some(id) = ctx.lookup_sibling(name) {
                return IrExprKind::Sibling(id).at(span);
            }
            if let Some(cap) = ctx.lookup_capture(name) {
                return IrExpr {
                    kind: IrExprKind::Capture(cap),
                    span,
                };
            }
        }

        // 2. Check enclosing functions for closure capture
        if self.fn_stack.len() > 1 {
            if let Some(cap_idx) = self.capture_from_enclosing(self.fn_stack.len() - 1, name) {
                return IrExpr {
                    kind: IrExprKind::Capture(cap_idx),
                    span,
                };
            }
        }

        // 3. Top-level globals
        if let Some(&slot) = self.global_names.get(name) {
            return IrExpr {
                kind: IrExprKind::Global(slot),
                span,
            };
        }

        // 4. Built-in prelude functions
        if let Some(b) = match name {
            "println" => Some(BuiltinId::Println),
            "eprintln" => Some(BuiltinId::Eprintln),
            "panic" => Some(BuiltinId::Panic),
            "show" => Some(BuiltinId::Show),
            "~quoted" => Some(BuiltinId::Quoted),
            "~first_piece" => Some(BuiltinId::FirstPiece),
            "~hash_of" => Some(BuiltinId::HashOf),
            "~print_out" => Some(BuiltinId::PrintOut),
            "~print_err" => Some(BuiltinId::PrintErr),
            "~stop" => Some(BuiltinId::Panic),
            "~next_line" => Some(BuiltinId::ReadLine),
            "~given_args" => Some(BuiltinId::Args),
            "~time_now" => Some(BuiltinId::Now),
            "~random_bits" => Some(BuiltinId::Entropy),
            _ => name.strip_prefix('~').and_then(BuiltinId::of_std),
        } {
            return IrExpr {
                kind: IrExprKind::Builtin(b),
                span,
            };
        }

        self.emit_unbound_name(name, span);
        IrExpr {
            kind: IrExprKind::Unit,
            span,
        }
    }

    /// Recursively thread a captured variable from an outer function down to `depth`.
    fn capture_from_enclosing(&mut self, depth: usize, name: &str) -> Option<u16> {
        if depth == 0 {
            return None;
        }
        let parent = depth - 1;
        let src = if let Some(slot) = self.fn_stack[parent].lookup_local(name) {
            CaptureSource::Local(slot)
        } else if let Some(id) = self.fn_stack[parent].lookup_sibling(name) {
            CaptureSource::Sibling(id)
        } else if let Some(cap) = self.fn_stack[parent].lookup_capture(name) {
            CaptureSource::Capture(cap)
        } else {
            let parent_cap = self.capture_from_enclosing(parent, name)?;
            CaptureSource::Capture(parent_cap)
        };
        let ctx = &mut self.fn_stack[depth];
        // A definition and its evidence have two names.
        if let Some(same) = ctx.captures.iter().position(|(_, s)| *s == src).filter(|_| name.contains('~')) {
            return Some(same as u16);
        }
        let idx = ctx.captures.len() as u16;
        ctx.captures.push((name.to_string(), src));
        Some(idx)
    }
}
