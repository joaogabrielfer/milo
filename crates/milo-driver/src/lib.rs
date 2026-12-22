use milo_hir::{lower_checked, lower_file, LowerResult};
use milo_ir::IrProgram;
use milo_syntax::ast::{ExprKind, File, Item, ItemKind};
use milo_syntax::{lex, lift_types, parse, Diagnostic, FileId, LexResult, ParseResult, Severity, Span};
use milo_vm::{BufferedIo, RuntimeError, RuntimeIo, Value, Vm};
use std::collections::HashMap;

pub use milo_types::TypeAt;
use milo_types::TypeMatch;

/// Abstract source database — decouples the compiler from the OS filesystem so the
/// exact same engine runs natively in the CLI and inside WebAssembly (`std.milo`).
pub trait SourceDb {
    fn file_name(&self, id: FileId) -> &str;
    fn source(&self, id: FileId) -> &str;
}

#[derive(Default)]
pub struct InMemoryDb {
    files: Vec<(String, String)>,
    by_name: HashMap<String, FileId>,
}

impl InMemoryDb {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_file(&mut self, name: impl Into<String>, src: impl Into<String>) -> FileId {
        let name = name.into();
        let src = src.into();
        if let Some(&id) = self.by_name.get(&name) {
            self.files[id.0 as usize].1 = src;
            return id;
        }
        let id = FileId(self.files.len() as u32);
        self.by_name.insert(name.clone(), id);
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
    let program = File {
        module_attrs: file.module_attrs.clone(),
        items: file
            .items
            .iter()
            .zip(&excluded)
            .filter(|(_, ex)| !**ex)
            .map(|(it, _)| it.clone())
            .collect(),
        hides_types: file.hides_types,
        span: file.span,
    };
    (program, groups)
}

/// `file` without the `@expect_error` bindings other than `group`.
fn with_only(file: &File, groups: &[ExpectErrorGroup], group: &ExpectErrorGroup) -> File {
    File {
        module_attrs: file.module_attrs.clone(),
        items: file
            .items
            .iter()
            .enumerate()
            .filter(|(idx, _)| group.items.contains(idx) || !groups.iter().any(|g| g.items.contains(idx)))
            .map(|(_, it)| it.clone())
            .collect(),
        hides_types: file.hides_types,
        span: file.span,
    }
}

/// Compiles `file` with only `group` added back, and checks that it fails with the
/// expected code. Errors are attributed to the binding when their primary span lies
/// inside it.
fn check_expect_error(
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
    let diagnostics = analyze(&with_only(file, groups, group)).lowered.diagnostics;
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

/// Moves the types in modules to the top (`lift.rs`) and resolves names.
fn resolve(file: &File) -> (File, LowerResult) {
    let lifted = lift_types(file);
    let mut lowered = lower_file(&lifted.file);
    lowered.diagnostics.splice(0..0, lifted.diagnostics);
    (lifted.file, lowered)
}

/// Resolves names, checks types, and lowers. Each step runs only if the ones before it had
/// no errors, so it can rely on them. The program can run only if there are none.
fn analyze(file: &File) -> Analysis {
    let (file, mut lowered) = resolve(file);
    if has_errors(&lowered.diagnostics) {
        return Analysis { lowered, bindings: Vec::new(), expected_types: Vec::new() };
    }
    let checked = milo_types::check_file(&file);
    if !has_errors(&checked.diagnostics) {
        lowered = lower_checked(&file, &checked.facts);
    }
    lowered.diagnostics.extend(checked.diagnostics);
    Analysis { lowered, bindings: checked.bindings, expected_types: checked.expected_types }
}

struct Analysis {
    lowered: LowerResult,
    bindings: Vec<milo_types::BindingType>,
    expected_types: Vec<milo_types::ExpectedType>,
}

/// The inferred types of `file`'s top-level bindings, or the diagnostics that stopped
/// checking. `@expect_error` bindings are left out, as in `compile_file`.
pub fn infer_types(db: &dyn SourceDb, file: FileId) -> Result<Vec<milo_types::BindingType>, Vec<Diagnostic>> {
    let parsed = parse(file, db.source(file));
    if has_errors(&parsed.diagnostics) {
        return Err(parsed.diagnostics);
    }
    let (program_file, _) = split_expect_errors(&parsed.file);
    let analysis = analyze(&program_file);
    if has_errors(&analysis.lowered.diagnostics) {
        return Err(analysis.lowered.diagnostics);
    }
    Ok(analysis.bindings)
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
    let (checked, named) = resolve(&checked);
    if has_errors(&named.diagnostics) {
        return None;
    }
    milo_types::check_file(&checked).types.at(offset)
}

/// The type of every expression and name of `file`, in source order. Like `infer_types`, it
/// leaves out `@expect_error` bindings.
pub fn all_types(db: &dyn SourceDb, file: FileId) -> Result<Vec<TypeAt>, Vec<Diagnostic>> {
    let parsed = parse(file, db.source(file));
    if has_errors(&parsed.diagnostics) {
        return Err(parsed.diagnostics);
    }
    let (program_file, _) = split_expect_errors(&parsed.file);
    let (program_file, named) = resolve(&program_file);
    if has_errors(&named.diagnostics) {
        return Err(named.diagnostics);
    }
    let checked = milo_types::check_file(&program_file);
    if has_errors(&checked.diagnostics) {
        return Err(checked.diagnostics);
    }
    Ok(checked.types.all())
}

/// Parses and lowers `file`. `@expect_error` bindings are excluded from the program;
/// `test_file` checks them.
pub fn compile_file(db: &dyn SourceDb, file: FileId) -> CompileOutput {
    compile(db, file).0
}

/// `compile_file`, with what `milo test` needs to check `@expect_type`.
fn compile(db: &dyn SourceDb, file: FileId) -> (CompileOutput, Vec<milo_types::ExpectedType>) {
    let parsed = parse(file, db.source(file));
    let mut diagnostics = parsed.diagnostics;
    if has_errors(&diagnostics) {
        return (CompileOutput { program: None, diagnostics }, Vec::new());
    }

    let (program_file, _) = split_expect_errors(&parsed.file);
    let analysis = analyze(&program_file);
    diagnostics.extend(analysis.lowered.diagnostics);
    let program = if has_errors(&diagnostics) {
        None
    } else {
        Some(analysis.lowered.program)
    };
    (CompileOutput { program, diagnostics }, analysis.expected_types)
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
    run_program(&program, io, compiled.diagnostics)
}

/// Runs `main ()` of an already compiled program. `warnings` are passed through to the
/// output, so a caller can report them before running (as `milo run` does).
pub fn run_program(
    program: &IrProgram,
    io: &mut dyn RuntimeIo,
    warnings: Vec<Diagnostic>,
) -> Result<RunOutput, RunFailure> {
    let mut vm = Vm::compile(program);
    match vm.run_main(io) {
        Ok(value) => Ok(RunOutput {
            value,
            max_frame_depth: vm.max_frame_depth(),
            warnings,
        }),
        Err(err) => Err(RunFailure::Runtime(err)),
    }
}

/// What the process reports for the result of `main ()` (docs/04, Program Entry Point): the
/// exit code, and the message for standard error.
pub fn exit_status(result: &Value) -> (i32, Option<String>) {
    match result {
        Value::Bool(false) => (1, None),
        Value::Ctor { id, fields, .. } if *id == milo_ir::CTOR_ERR => match &fields[..] {
            [Value::Unit] | [] => (1, Some("error".into())),
            [e, ..] => (1, Some(format!("error: {e}"))),
        },
        _ => (0, None),
    }
}

/// Run all `@expect`, `@expect_type`, `@test` and `@expect_error` bindings in `file` against a fake
/// captured IO root. Warnings are returned in `diagnostics` but don't fail the report.
pub fn test_file(db: &dyn SourceDb, file: FileId) -> TestReport {
    let (compiled, expected_types) = compile(db, file);
    let Some(program) = compiled.program else {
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
        .map(|g| check_expect_error(&parsed.file, &groups, g))
        .collect();
    // A binding that must fail has no type to compare.
    let failing = groups.iter().filter(|g| parsed.file.items[g.items[0]].attrs.iter().any(|a| a.is("expect_type")));
    results.extend(failing.map(|g| TestCaseResult {
        name: format!("@expect_type {}", g.name),
        passed: false,
        detail: Some("a binding with `@expect_error` has no type".into()),
    }));
    results.extend(expected_types.iter().map(|e| check_expect_type(db.source(file), e)));

    let mut vm = Vm::compile(&program);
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

    for exp in &program.expects {
        let actual = vm.get_global(exp.actual_global).clone();
        match vm.eval_expr(&exp.expected, &mut io) {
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
            Ok(other @ Value::Ctor { id, .. }) if id == milo_ir::CTOR_ERR => {
                results.push(TestCaseResult {
                    name: format!("@test {}", test.name),
                    passed: false,
                    detail: Some(format!("test returned `{other}`")),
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
    for (i, d) in diagnostics.iter().enumerate() {
        if i > 0 {
            out.push('\n');
        }
        out.push_str(&d.render_with(config, |fid| (db.file_name(fid), db.source(fid))));
    }
    out
}
