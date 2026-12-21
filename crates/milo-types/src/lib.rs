//! The Milo type checker (milestone M3). See `DESIGN.md`.

mod infer;
mod narrow;
mod solve;
mod types;

use milo_syntax::ast::File;
use milo_syntax::{Diagnostic, Span};

/// The inferred type of a top-level binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BindingType {
    pub name: String,
    pub span: Span,
    /// The type as Milo source, e.g. `(Int, Int) -> Int`.
    pub ty: String,
}

pub struct CheckResult {
    pub diagnostics: Vec<Diagnostic>,
    /// Top-level bindings in the order they were checked (dependencies first).
    pub bindings: Vec<BindingType>,
}

/// Type-checks a file that has already passed name resolution (`milo-hir`).
pub fn check_file(file: &File) -> CheckResult {
    let mut c = infer::Checker::new();
    c.check_file(file);
    let bindings = c
        .top
        .iter()
        .map(|b| {
            let ty = match &b.scheme {
                infer::Scheme::Mono(t) | infer::Scheme::Poly { ty: t, .. } => c.s.display(t, true),
            };
            BindingType { name: b.name.clone(), span: b.span, ty }
        })
        .collect();
    let mut diagnostics = std::mem::take(&mut c.diags);
    diagnostics.sort_by_key(|d| (d.span.file, d.span.start));
    CheckResult { diagnostics, bindings }
}
