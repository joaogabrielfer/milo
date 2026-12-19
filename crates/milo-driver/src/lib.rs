use milo_hir::lower_file;
use milo_ir::IrProgram;
use milo_syntax::{lex, parse, Diagnostic, FileId, LexResult, ParseResult};
use milo_vm::{BufferedIo, RuntimeError, RuntimeIo, Value, Vm};
use std::collections::HashMap;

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

pub struct CompileOutput {
    pub program: Option<IrProgram>,
    pub diagnostics: Vec<Diagnostic>,
}

#[derive(Debug)]
pub struct RunOutput {
    pub value: Value,
    pub max_frame_depth: usize,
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
        self.diagnostics.is_empty() && self.results.iter().all(|r| r.passed)
    }
}

pub fn lex_file(db: &dyn SourceDb, file: FileId) -> LexResult {
    lex(file, db.source(file))
}

pub fn parse_file(db: &dyn SourceDb, file: FileId) -> ParseResult {
    parse(file, db.source(file))
}

pub fn compile_file(db: &dyn SourceDb, file: FileId) -> CompileOutput {
    let parsed = parse(file, db.source(file));
    let mut diagnostics = parsed.diagnostics;
    if !diagnostics.is_empty() {
        return CompileOutput {
            program: None,
            diagnostics,
        };
    }

    let lowered = lower_file(&parsed.file);
    diagnostics.extend(lowered.diagnostics);
    if !diagnostics.is_empty() {
        return CompileOutput {
            program: None,
            diagnostics,
        };
    }

    CompileOutput {
        program: Some(lowered.program),
        diagnostics,
    }
}

pub fn run_file(
    db: &dyn SourceDb,
    file: FileId,
    io: &mut dyn RuntimeIo,
) -> Result<RunOutput, RunFailure> {
    let compiled = compile_file(db, file);
    if !compiled.diagnostics.is_empty() {
        return Err(RunFailure::Compile(compiled.diagnostics));
    }
    let program = compiled.program.unwrap();
    let mut vm = Vm::compile(&program);
    match vm.run_main(io) {
        Ok(value) => Ok(RunOutput {
            value,
            max_frame_depth: vm.max_frame_depth(),
        }),
        Err(err) => Err(RunFailure::Runtime(err)),
    }
}

/// Run all `@expect` and `@test` bindings in `file` against a fake captured IO root.
pub fn test_file(db: &dyn SourceDb, file: FileId) -> TestReport {
    let compiled = compile_file(db, file);
    if !compiled.diagnostics.is_empty() {
        return TestReport {
            results: Vec::new(),
            diagnostics: compiled.diagnostics,
        };
    }
    let program = compiled.program.unwrap();
    let mut vm = Vm::compile(&program);
    let mut io = BufferedIo::default();
    if let Err(err) = vm.initialize(&mut io) {
        return TestReport {
            results: vec![TestCaseResult {
                name: "<module_init>".into(),
                passed: false,
                detail: Some(err.to_string()),
            }],
            diagnostics: Vec::new(),
        };
    }

    let mut results = Vec::new();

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
        diagnostics: Vec::new(),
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
