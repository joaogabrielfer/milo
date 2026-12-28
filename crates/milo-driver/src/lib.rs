use milo_hir::{lower_checked, lower_file, LowerResult};
use milo_ir::{json, FnId, IrExpr, IrExprKind, IrProgram};
use milo_syntax::ast::{ExprKind, File, Item, ItemKind};
use milo_syntax::{lex, link, parse, std_file, Diagnostic, FileId, LexResult, LineIndex, ParseResult, Severity, Span, PRELUDE_FILE, PRELUDE_PATH, PRELUDE_SOURCE};
use milo_vm::watch::Call;
use milo_vm::{BufferedIo, RuntimeError, RuntimeIo, Value, Vm};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::fmt::Write;
use std::rc::Rc;
use std::time::{Duration, Instant};

mod backend;
mod costs;
mod load;
use backend::Machine;
use costs::Costs;
pub use backend::{Backend, Setup};
pub use milo_native::{ClifRewrites, NativeOptions};
pub use milo_opt::{Effects, EffectsOf, PassPlan, Passes};
pub use load::imported_files;
pub use milo_types::TypeAt;
use milo_types::TypeMatch;

/// Abstract source database — decouples the compiler from the OS filesystem so the
/// exact same engine runs natively in the CLI and inside WebAssembly (`std.milo`).
pub trait SourceDb {
    fn file_name(&self, id: FileId) -> &str;
    fn source(&self, id: FileId) -> &str;
    /// The file with this path, as `import` finds it.
    fn find(&self, path: &str) -> Option<FileId>;
}

#[derive(Default)]
pub struct InMemoryDb {
    files: Vec<(String, String)>,
    /// By the path without `.` and `..`, so that each file is there once.
    by_path: HashMap<String, FileId>,
}

impl InMemoryDb {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_file(&mut self, name: impl Into<String>, src: impl Into<String>) -> FileId {
        let name = name.into();
        let src = src.into();
        let path = load::normal(&name);
        if let Some(&id) = self.by_path.get(&path) {
            self.files[id.0 as usize].1 = src;
            return id;
        }
        let id = FileId(self.files.len() as u32);
        self.by_path.insert(path, id);
        self.files.push((name, src));
        id
    }
}

impl SourceDb for InMemoryDb {
    fn file_name(&self, id: FileId) -> &str {
        &self.files[id.0 as usize].0
    }

    fn source(&self, id: FileId) -> &str {
        &self.files[id.0 as usize].1
    }

    fn find(&self, path: &str) -> Option<FileId> {
        self.by_path.get(&load::normal(path)).copied()
    }
}

/// Whether any diagnostic is an error. Warnings and infos never block a build.
pub fn has_errors(diagnostics: &[Diagnostic]) -> bool {
    diagnostics.iter().any(|d| d.severity == Severity::Error)
}

pub struct CompileOutput {
    /// `Some` whenever there are no errors (warnings may still be present).
    pub program: Option<IrProgram>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug)]
pub struct RunOutput {
    pub value: Value,
    pub max_frame_depth: usize,
    /// Non-fatal diagnostics (warnings) reported while compiling.
    pub warnings: Vec<Diagnostic>,
}

#[derive(Debug, Clone)]
pub struct TestCaseResult {
    pub name: String,
    pub passed: bool,
    pub detail: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TestReport {
    pub results: Vec<TestCaseResult>,
    pub diagnostics: Vec<Diagnostic>,
}

impl TestReport {
    pub fn all_passed(&self) -> bool {
        !has_errors(&self.diagnostics) && self.results.iter().all(|r| r.passed)
    }
}

/// A binding marked `@expect_error = $code` (docs/01, built-in attributes). It is
/// excluded from the program, and `milo test` checks that compiling it fails with `$code`.
struct ExpectErrorGroup {
    name: String,
    /// Expected diagnostic code, normalized to start with `$`.
    code: Option<String>,
    span: Span,
    /// Indices into `File::items` (several for a multi-clause function).
    items: Vec<usize>,
}

fn item_def_name(item: &Item) -> Option<&str> {
    match &item.kind {
        ItemKind::Def(def) => match &def.lhs {
            milo_syntax::ast::DefLhs::Name(id) => Some(id.name.as_str()),
            _ => None,
        },
        ItemKind::Decl { name, .. } => Some(name.name.as_str()),
        _ => None,
    }
}

/// Splits `@expect_error` bindings out of `file`. A multi-clause function's later
/// clauses (consecutive definitions with the same name) belong to its group.
fn split_expect_errors(file: &File) -> (File, Vec<ExpectErrorGroup>) {
    let mut groups: Vec<ExpectErrorGroup> = Vec::new();
    let mut excluded = vec![false; file.items.len()];
    let mut i = 0;
    while i < file.items.len() {
        let item = &file.items[i];
        let attr = item
            .attrs
            .iter()
            .find(|a| a.is("expect_error"));
        let Some(attr) = attr else {
            i += 1;
            continue;
        };
        let code = match attr.value.as_ref().map(|v| &v.kind) {
            Some(ExprKind::Atom(a)) => Some(format!("${}", a.trim_start_matches('$'))),
            _ => None,
        };
        let name = item_def_name(item).unwrap_or("<binding>").to_string();
        let mut group = ExpectErrorGroup {
            name: name.clone(),
            code,
            span: item.span,
            items: vec![i],
        };
        excluded[i] = true;
        i += 1;
        // The instances that `deriving` makes for a type.
        while file.items.get(i).is_some_and(|it| group.span.start <= it.span.start && it.span.end <= group.span.end) {
            excluded[i] = true;
            group.items.push(i);
            i += 1;
        }
        while i < file.items.len()
            && matches!(file.items[i].kind, ItemKind::Def(_))
            && item_def_name(&file.items[i]) == Some(name.as_str())
            && file.items[i].attrs.iter().all(|a| a.is_doc_comment)
        {
            excluded[i] = true;
            group.items.push(i);
            group.span = group.span.merge(file.items[i].span);
            i += 1;
        }
        groups.push(group);
    }
    let program = keep_items(file, |i| !excluded[i]);
    (program, groups)
}

/// `file` with some of its items, and what they import.
fn keep_items(file: &File, keep: impl Fn(usize) -> bool) -> File {
    let (kept, left): (Vec<_>, Vec<_>) = file.items.iter().enumerate().partition(|(i, _)| keep(*i));
    let is_left = |span: &Span| left.iter().any(|(_, item)| item.span.start <= span.start && span.end <= item.span.end);
    File {
        module_attrs: file.module_attrs.clone(),
        items: kept.into_iter().map(|(_, item)| item.clone()).collect(),
        hides_types: file.hides_types,
        names_sequence: file.names_sequence,
        names_try: file.names_try,
        std: file.std.clone(),
        imports: file.imports.iter().filter(|(_, span)| !is_left(span)).cloned().collect(),
        names: file.names.clone(),
        derived: file.derived.clone(),
        span: file.span,
    }
}

/// `file` without its `@expect_error` bindings.
pub(crate) fn without_expect_errors(file: &File) -> File {
    split_expect_errors(file).0
}

/// `file` without the `@expect_error` bindings other than `group`.
fn with_only(file: &File, groups: &[ExpectErrorGroup], group: &ExpectErrorGroup) -> File {
    keep_items(file, |i| group.items.contains(&i) || !groups.iter().any(|g| g.items.contains(&i)))
}

/// Compiles `file` with only `group` added back, and checks that it fails with the
/// expected code. Errors are attributed to the binding when their primary span lies
/// inside it.
fn check_expect_error(
    db: &dyn SourceDb,
    file: &File,
    groups: &[ExpectErrorGroup],
    group: &ExpectErrorGroup,
) -> TestCaseResult {
    let test_name = format!("@expect_error {}", group.name);
    let Some(code) = &group.code else {
        return TestCaseResult {
            name: test_name,
            passed: false,
            detail: Some("`@expect_error` needs a diagnostic code, as in `@expect_error = $unboundName`".into()),
        };
    };
    let diagnostics = analyze(db, with_only(file, groups, group), &mut Stages::default()).diagnostics;
    let inside = |d: &&Diagnostic| {
        d.severity == Severity::Error
            && d.span.file == group.span.file
            && d.span.start >= group.span.start
            && d.span.end <= group.span.end
    };
    let errors: Vec<&Diagnostic> = diagnostics.iter().filter(inside).collect();
    if errors.iter().any(|d| &d.code == code) {
        return TestCaseResult {
            name: test_name,
            passed: true,
            detail: None,
        };
    }
    let detail = if errors.is_empty() {
        format!("expected the error `{code}`, but the binding compiled without errors")
    } else {
        let got: Vec<String> = errors.iter().map(|d| format!("`{}` ({})", d.code, d.message)).collect();
        format!("expected the error `{code}`, got {}", got.join(", "))
    };
    TestCaseResult {
        name: test_name,
        passed: false,
        detail: Some(detail),
    }
}

pub fn lex_file(db: &dyn SourceDb, file: FileId) -> LexResult {
    lex(file, db.source(file))
}

pub fn parse_file(db: &dyn SourceDb, file: FileId) -> ParseResult {
    parse(file, db.source(file))
}

/// How long each stage of the compiler took.
#[derive(Default)]
struct Stages(Vec<(&'static str, Duration)>);

impl Stages {
    fn time<T>(&mut self, stage: &'static str, f: impl FnOnce() -> T) -> T {
        let start = Instant::now();
        let result = f();
        self.0.push((stage, start.elapsed()));
        result
    }
}

/// A program whose names all mean something, unless there are errors.
struct Resolved {
    /// All of its files as one.
    file: File,
    /// `None` if some of it is missing: that would be reported again wherever it is used.
    program: Option<IrProgram>,
    /// What loading and linking say, then what lowering says.
    before: Vec<Diagnostic>,
    lowering: Vec<Diagnostic>,
}

impl Resolved {
    fn diagnostics(self) -> Vec<Diagnostic> {
        [self.before, self.lowering].concat()
    }

    fn failed(&self) -> bool {
        self.program.is_none() || has_errors(&self.before) || has_errors(&self.lowering)
    }
}

/// Loads the files that `root` imports, makes one file of all of them, and resolves names.
fn resolve(db: &dyn SourceDb, root: File, stages: &mut Stages) -> Resolved {
    let loaded = stages.time("load", || load::load(db, root));
    let mut before = loaded.diagnostics;
    if has_errors(&before) {
        let file = loaded.sources.into_iter().next_back().expect("the root is always loaded").file;
        return Resolved { file, program: None, before, lowering: Vec::new() };
    }
    let linked = stages.time("link", || link(loaded.sources));
    before.extend(linked.diagnostics);
    if linked.broken {
        return Resolved { file: linked.file, program: None, before, lowering: Vec::new() };
    }
    let lowered = stages.time("names", || lower_file(&linked.file));
    Resolved { file: linked.file, program: Some(lowered.program), before, lowering: lowered.diagnostics }
}

/// Resolves names, checks types, and lowers. Each step runs only if the ones before it had
/// no errors, so it can rely on them. The program can run only if there are none.
fn analyze(db: &dyn SourceDb, root: File, stages: &mut Stages) -> Analysis {
    let mut resolved = resolve(db, root, stages);
    if resolved.failed() {
        return Analysis { program: None, diagnostics: resolved.diagnostics(), checked: None };
    }
    let checked = stages.time("types", || milo_types::check_file(&resolved.file));
    if !has_errors(&checked.diagnostics) {
        // Its diagnostics include those of the first time.
        let LowerResult { program, diagnostics } = stages.time("lower", || lower_checked(&resolved.file, &checked.facts));
        (resolved.program, resolved.lowering) = (Some(program), diagnostics);
    }
    let program = resolved.program.take();
    let mut diagnostics = resolved.diagnostics();
    diagnostics.extend(checked.diagnostics.iter().cloned());
    Analysis { program, diagnostics, checked: Some(checked) }
}

struct Analysis {
    program: Option<IrProgram>,
    diagnostics: Vec<Diagnostic>,
    /// `None` if there were errors before types were checked.
    checked: Option<milo_types::CheckResult>,
}

/// The inferred types of `file`'s top-level bindings, or the diagnostics that stopped
/// checking. `@expect_error` bindings are left out, as in `compile_file`.
pub fn infer_types(db: &dyn SourceDb, file: FileId) -> Result<Vec<milo_types::BindingType>, Vec<Diagnostic>> {
    let parsed = parse(file, db.source(file));
    if has_errors(&parsed.diagnostics) {
        return Err(parsed.diagnostics);
    }
    let program_file = without_expect_errors(&parsed.file);
    let analysis = analyze(db, program_file, &mut Stages::default());
    if has_errors(&analysis.diagnostics) {
        return Err(analysis.diagnostics);
    }
    Ok(analysis.checked.map(|c| c.bindings()).unwrap_or_default())
}

/// The type of the smallest expression or name that contains the byte `offset`, for an
/// editor. It works while the file has type errors, and inside `@expect_error` bindings, but
/// not while there are syntax errors or unbound names.
pub fn type_at(db: &dyn SourceDb, file: FileId, offset: u32) -> Option<TypeAt> {
    let parsed = parse(file, db.source(file));
    if has_errors(&parsed.diagnostics) {
        return None;
    }
    let (program_file, groups) = split_expect_errors(&parsed.file);
    let failing = groups.iter().find(|g| g.span.start <= offset && offset < g.span.end);
    let checked = match failing {
        Some(g) => with_only(&parsed.file, &groups, g),
        None => program_file,
    };
    let resolved = resolve(db, checked, &mut Stages::default());
    if resolved.failed() {
        return None;
    }
    milo_types::check_file(&resolved.file).types.at(file, offset)
}

/// The type of every expression and name of `file`, in source order. Like `infer_types`, it
/// leaves out `@expect_error` bindings.
pub fn all_types(db: &dyn SourceDb, file: FileId) -> Result<Vec<TypeAt>, Vec<Diagnostic>> {
    let parsed = parse(file, db.source(file));
    if has_errors(&parsed.diagnostics) {
        return Err(parsed.diagnostics);
    }
    let program_file = without_expect_errors(&parsed.file);
    let resolved = resolve(db, program_file, &mut Stages::default());
    if resolved.failed() {
        return Err(resolved.diagnostics());
    }
    let checked = milo_types::check_file(&resolved.file);
    if has_errors(&checked.diagnostics) {
        return Err(checked.diagnostics);
    }
    Ok(checked.types.all(file))
}

/// Parses and lowers `file`. `@expect_error` bindings are excluded from the program;
/// `test_file` checks them.
pub fn compile_file(db: &dyn SourceDb, file: FileId) -> CompileOutput {
    compile(db, file, &mut Stages::default()).0
}

/// `compile_file`, with how long each stage took, in order.
pub fn compile_stages(db: &dyn SourceDb, file: FileId) -> (CompileOutput, Vec<(&'static str, Duration)>) {
    let mut stages = Stages::default();
    let out = compile(db, file, &mut stages).0;
    (out, stages.0)
}

/// `compile_file`, with the program as it runs: after the passes of `milo-opt`.
pub fn optimized_file(db: &dyn SourceDb, file: FileId) -> CompileOutput {
    optimized_file_with(db, file, &Passes::default())
}

pub fn optimized_file_with(db: &dyn SourceDb, file: FileId, passes: &Passes) -> CompileOutput {
    let mut out = compile_file(db, file);
    out.program.iter_mut().for_each(|p| milo_opt::optimize(p, passes));
    out
}

/// What each pass does to a program, as lines of JSON: one for the program as it is lowered, with
/// all of its functions and top-level values, and one after each pass with those that it changed or
/// made. `milo_ir::json` says how they are written.
pub fn passes_as_json(mut program: IrProgram, passes: &Passes) -> String {
    let mut out = String::new();
    let mut before: (Vec<String>, Vec<String>) = Default::default();
    milo_opt::optimize_and_see(&mut program, passes, &mut |after, p| {
        let effects = milo_opt::EffectsOf::new(p);
        let functions: Vec<String> = p.functions.iter().map(|f| json::function(f, Some(&mut effects.function(f.id).names()))).collect();
        let globals: Vec<String> = p.globals.iter().map(json::global).collect();
        let changed = |now: &[String], old: &[String]| json::array(now.iter().enumerate().filter(|(i, x)| old.get(*i) != Some(x)).map(|(_, x)| x.clone()));
        let _ = write!(out, "{{\"after\":{},", json::text(after));
        if after == "lowering" {
            let constructors = p.constructors.iter().map(|c| json::array([json::text(&c.name), c.arity.to_string()]));
            let main = p.main_fn.map_or("null".to_string(), |id| id.0.to_string());
            let _ = write!(out, "\"constructors\":{},\"main\":{main},", json::array(constructors));
        }
        let order = json::array(p.init_order.iter().map(u16::to_string));
        let _ = writeln!(out, "\"order\":{order},\"functions\":{},\"globals\":{}}}", changed(&functions, &before.0), changed(&globals, &before.1));
        before = (functions, globals);
    });
    out
}

/// The pure functions of a program after its passes, as lines of JSON, with some of the arguments
/// that they got and what they gave while its tests and `main ()` ran with a fake root. A pure part
/// of any other function is a function here too. The first line has what they refer to. With
/// `costs`, each function has the size of its code and each call has how long it takes in machine
/// code, which isn't the same every time.
pub fn pure_as_json(mut program: IrProgram, passes: &Passes, costs: bool) -> String {
    milo_opt::optimize(&mut program, passes);
    let part_of = milo_opt::split(&mut program);
    let effects = EffectsOf::new(&program);
    let is_pure = |id| effects.function(id).is_pure();

    let mut calls = vec![Vec::new(); program.functions.len()];
    let mut seen = HashSet::new();
    let found = values_seen(&program, is_pure);
    let mut costs = costs.then(|| Costs::new(program.clone(), &found));
    for (i, c) in found.iter().enumerate() {
        let values = |vs: &[IrExpr]| json::array(vs.iter().map(json::expr));
        let given = format!("\"args\":{},\"captures\":{}", values(&c.args), values(&c.captures));
        if seen.insert((c.function, given.clone())) {
            let result = match &c.result {
                Ok(v) => format!("\"result\":{}", json::expr(v)),
                Err(e) => format!("\"error\":{}", json::text(e)),
            };
            let time = costs.as_mut().map(|costs| format!(",\"ns\":{}", costs.call(i).map_or("null".to_string(), |ns| format!("{ns:.1}"))));
            calls[c.function].push(format!("{{{given},{result}{}}}", time.unwrap_or_default()));
        }
    }

    let constructors = program.constructors.iter().map(|c| json::array([json::text(&c.name), c.arity.to_string()]));
    let globals = program.globals.iter().map(json::global);
    let mut out = format!("{{\"constructors\":{},\"globals\":{}}}\n", json::array(constructors), json::array(globals));
    for (f, calls) in program.functions.iter().zip(calls) {
        // A function that isn't called any more has nothing in it.
        if !is_pure(f.id) || matches!(f.body.kind, IrExprKind::Unit) {
            continue;
        }
        let whole = part_of[f.id.0 as usize].map_or("null".to_string(), |id| json::text(&program.functions[id.0 as usize].name));
        let function = json::function(f, Some(&mut effects.function(f.id).names()));
        let code = costs.as_ref().map(|costs| {
            let ops = costs.bytecode(f.id).into_iter().map(|(name, n)| format!("{}:{n}", json::text(&name)));
            let size = costs.machine_code(f.id).map_or("null".to_string(), |n| n.to_string());
            format!("\"bytecode\":{{{}}},\"machine_code\":{size},", ops.collect::<Vec<_>>().join(","))
        });
        let _ = writeln!(out, "{{\"function\":{function},\"part_of\":{whole},{}\"calls\":{}}}", code.unwrap_or_default(), json::array(calls));
    }
    out
}

/// Runs all that `program` has with a fake root, and gives calls of the `watched` functions. A test
/// that fails is as good as any other.
pub fn values_seen(program: &IrProgram, watched: impl Fn(FnId) -> bool) -> Vec<Call> {
    let mut vm = Vm::watching(program, watched);
    if vm.initialize(&mut BufferedIo::default()).is_ok() {
        for e in &program.expects {
            let _ = vm.eval_expr(&e.expected, &mut BufferedIo::default());
        }
        for id in program.tests.iter().map(|t| t.fn_id).chain(program.main_fn) {
            let args = vec![Value::Unit; program.functions[id.0 as usize].arity as usize];
            let _ = vm.call_fn(id, args, &mut BufferedIo::default());
        }
    }
    vm.take_calls()
}

/// `compile_file`, with what `milo test` needs to check `@expect_type`.
fn compile(db: &dyn SourceDb, file: FileId, stages: &mut Stages) -> (CompileOutput, Vec<milo_types::ExpectedType>) {
    let parsed = stages.time("parse", || parse(file, db.source(file)));
    let mut diagnostics = parsed.diagnostics;
    if has_errors(&diagnostics) {
        return (CompileOutput { program: None, diagnostics }, Vec::new());
    }

    let program_file = without_expect_errors(&parsed.file);
    let analysis = analyze(db, program_file, stages);
    diagnostics.extend(analysis.diagnostics);
    let program = analysis.program.filter(|_| !has_errors(&diagnostics));
    let expected_types = analysis.checked.map(|c| c.expected_types).unwrap_or_default();
    (CompileOutput { program, diagnostics }, expected_types)
}

/// The result of an `@expect_type`.
fn check_expect_type(source: &str, e: &milo_types::ExpectedType) -> TestCaseResult {
    let detail = match (&e.expected, &e.outcome) {
        (None, _) => Some("`@expect_type` needs a type, as in `@expect_type = Int -> String`".to_string()),
        (_, None) => Some("`@expect_type` only works on a top-level value or function".to_string()),
        (Some(span), Some((outcome, found))) => {
            // As written, on one line.
            let written = &source[span.start as usize..span.end as usize];
            let expected = written.split_whitespace().collect::<Vec<_>>().join(" ");
            match outcome {
                TypeMatch::Same => None,
                TypeMatch::Different => Some(format!("expected the type `{expected}`, got `{found}`")),
                TypeMatch::Narrower => Some(format!(
                    "expected the type `{expected}`, got `{found}`, which fits it but says more"
                )),
                TypeMatch::Unknown => Some(format!(
                    "expected the type `{expected}`, got `{found}`, where `?` is what the compiler doesn't know yet"
                )),
            }
        }
    };
    TestCaseResult { name: format!("@expect_type {}", e.name), passed: detail.is_none(), detail }
}

pub fn run_file(
    db: &dyn SourceDb,
    file: FileId,
    io: &mut dyn RuntimeIo,
) -> Result<RunOutput, RunFailure> {
    let compiled = compile_file(db, file);
    let Some(program) = compiled.program else {
        return Err(RunFailure::Compile(compiled.diagnostics));
    };
    run_program(program, io, compiled.diagnostics)
}

/// Runs `main ()` of an already compiled program. `warnings` are passed through to the
/// output, so a caller can report them before running (as `milo run` does).
pub fn run_program(program: IrProgram, io: &mut dyn RuntimeIo, warnings: Vec<Diagnostic>) -> Result<RunOutput, RunFailure> {
    run_program_with(Backend::default(), program, io, warnings)
}

pub fn run_program_with(
    backend: Backend,
    program: IrProgram,
    io: &mut dyn RuntimeIo,
    warnings: Vec<Diagnostic>,
) -> Result<RunOutput, RunFailure> {
    run_stages(&backend.into(), program, io, warnings).0
}

/// `run_program_with`, with how long each stage took, in order. The last one is running it.
pub fn run_stages(
    setup: &Setup,
    mut program: IrProgram,
    io: &mut dyn RuntimeIo,
    warnings: Vec<Diagnostic>,
) -> (Result<RunOutput, RunFailure>, Vec<(&'static str, Duration)>) {
    let mut stages = Stages::default();
    stages.time("optimize", || milo_opt::optimize(&mut program, &setup.passes));
    let code = match setup.backend {
        Backend::Vm => "bytecode",
        Backend::Native => "machine code",
    };
    let mut vm = stages.time(code, || Machine::new_with(setup.backend, &program, &setup.native));
    let result = match stages.time("run", || vm.run_main(io)) {
        Ok(value) => Ok(RunOutput {
            value,
            max_frame_depth: vm.max_frame_depth(),
            warnings,
        }),
        Err(err) => Err(RunFailure::Runtime(err)),
    };
    (result, stages.0)
}

/// Compiles a program to machine code, for `run_built` in another process of the same `milo`.
pub fn build_program(program: IrProgram, passes: &Passes) -> Vec<u8> {
    build_program_with(program, passes, &NativeOptions::default())
}

/// `build_program` with options for the CPU and the CLIF hooks.
pub fn build_program_with(mut program: IrProgram, passes: &Passes, options: &NativeOptions) -> Vec<u8> {
    milo_opt::optimize(&mut program, passes);
    milo_native::build_with(&program, options)
}

/// Runs `main ()` of what `build_program` gave. It has to be the first program in its thread.
pub fn run_built(built: &[u8], io: &mut dyn RuntimeIo) -> Result<Value, RuntimeError> {
    milo_native::Native::load(built).run_main(io)
}

/// What the process reports for the result of `main ()` (docs/04, Program Entry Point): the
/// exit code, and the message for standard error.
pub fn exit_status(result: &Value) -> (i32, Option<String>) {
    match (result, result.as_ctor()) {
        (Value::Bool(false), _) => (1, None),
        (_, Some((milo_ir::CTOR_ERR, fields))) => match fields {
            [Value::Unit] | [] => (1, Some("error".into())),
            [e, ..] => (1, Some(format!("error: {e}"))),
        },
        _ => (0, None),
    }
}

/// Run all `@expect`, `@expect_type`, `@test` and `@expect_error` bindings in `file` against a fake
/// captured IO root. Warnings are returned in `diagnostics` but don't fail the report.
pub fn test_file(db: &dyn SourceDb, file: FileId) -> TestReport {
    test_file_with(&Setup::default(), db, file)
}

pub fn test_file_with(setup: &Setup, db: &dyn SourceDb, file: FileId) -> TestReport {
    let (compiled, expected_types) = compile(db, file, &mut Stages::default());
    let Some(mut program) = compiled.program else {
        return TestReport {
            results: Vec::new(),
            diagnostics: compiled.diagnostics,
        };
    };
    let warnings = compiled.diagnostics;

    // `@expect_error` bindings: the file parsed, so re-parse once to get the AST.
    let parsed = parse(file, db.source(file));
    let (_, groups) = split_expect_errors(&parsed.file);
    let mut results: Vec<TestCaseResult> = groups
        .iter()
        .map(|g| check_expect_error(db, &parsed.file, &groups, g))
        .collect();
    // A binding that must fail has no type to compare.
    let failing = groups.iter().filter(|g| parsed.file.items[g.items[0]].attrs.iter().any(|a| a.is("expect_type")));
    results.extend(failing.map(|g| TestCaseResult {
        name: format!("@expect_type {}", g.name),
        passed: false,
        detail: Some("a binding with `@expect_error` has no type".into()),
    }));
    results.extend(expected_types.iter().map(|e| check_expect_type(db.source(file), e)));

    milo_opt::optimize(&mut program, &setup.passes);
    let mut vm = Machine::for_tests_with(setup.backend, &program, &setup.native);
    let mut io = BufferedIo::default();
    if let Err(err) = vm.initialize(&mut io) {
        results.push(TestCaseResult {
            name: "<module_init>".into(),
            passed: false,
            detail: Some(err.to_string()),
        });
        return TestReport {
            results,
            diagnostics: warnings,
        };
    }

    for (i, exp) in program.expects.iter().enumerate() {
        let actual = vm.global(exp.actual_global);
        match vm.expected(&program, i, &mut io) {
            Ok(expected) => {
                if actual == expected {
                    results.push(TestCaseResult {
                        name: format!("@expect {}", exp.name),
                        passed: true,
                        detail: None,
                    });
                } else {
                    results.push(TestCaseResult {
                        name: format!("@expect {}", exp.name),
                        passed: false,
                        detail: Some(format!("expected `{expected}`, got `{actual}`")),
                    });
                }
            }
            Err(err) => results.push(TestCaseResult {
                name: format!("@expect {}", exp.name),
                passed: false,
                detail: Some(err.to_string()),
            }),
        }
    }

    for test in &program.tests {
        let mut test_io = BufferedIo::default();
        match vm.call_fn(test.fn_id, vec![Value::Unit], &mut test_io) {
            Ok(Value::Unit | Value::Bool(true)) => results.push(TestCaseResult {
                name: format!("@test {}", test.name),
                passed: true,
                detail: None,
            }),
            Ok(Value::Bool(false)) => results.push(TestCaseResult {
                name: format!("@test {}", test.name),
                passed: false,
                detail: Some("test returned `False`".into()),
            }),
            Ok(other) if other.as_ctor().is_some_and(|(id, _)| id == milo_ir::CTOR_ERR) => {
                let detail = match other.as_ctor() {
                    // A text, or the message of an `Error`.
                    Some((_, [Value::String(why)])) => format!("test failed: {why}"),
                    _ => format!("test returned `{other}`"),
                };
                results.push(TestCaseResult {
                    name: format!("@test {}", test.name),
                    passed: false,
                    detail: Some(detail),
                })
            }
            Ok(other) => results.push(TestCaseResult {
                name: format!("@test {}", test.name),
                passed: false,
                detail: Some(format!("unexpected test result `{other}`")),
            }),
            Err(err) => results.push(TestCaseResult {
                name: format!("@test {}", test.name),
                passed: false,
                detail: Some(err.to_string()),
            }),
        }
    }

    TestReport {
        results,
        diagnostics: warnings,
    }
}

#[derive(Debug)]
pub enum RunFailure {
    Compile(Vec<Diagnostic>),
    Runtime(RuntimeError),
}

pub fn render_diagnostics(db: &dyn SourceDb, diagnostics: &[Diagnostic]) -> String {
    render_diagnostics_with(db, diagnostics, milo_syntax::RenderConfig { color: false })
}

pub fn render_diagnostics_with(
    db: &dyn SourceDb,
    diagnostics: &[Diagnostic],
    config: milo_syntax::RenderConfig,
) -> String {
    let mut out = String::new();
    // Finding the lines of a file takes as long as reading it, so each file does it once.
    let lines: RefCell<HashMap<FileId, Rc<LineIndex>>> = RefCell::default();
    let lookup = |file| {
        let (name, src) = if file == PRELUDE_FILE { (PRELUDE_PATH, PRELUDE_SOURCE) } else { std_file(file).unwrap_or_else(|| (db.file_name(file), db.source(file))) };
        let index = lines.borrow_mut().entry(file).or_insert_with(|| Rc::new(LineIndex::new(src))).clone();
        (name, src, index)
    };
    for (i, d) in diagnostics.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&d.render_with(config, lookup));
    }
    out
}
