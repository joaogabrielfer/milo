//! The Milo type checker (milestone M3). See `DESIGN.md`.

mod infer;
mod narrow;
mod solve;
mod types;

use milo_syntax::ast::File;
use milo_syntax::{Diagnostic, Span};
use std::collections::HashMap;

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
}

pub struct CheckResult {
    pub diagnostics: Vec<Diagnostic>,
    /// Top-level bindings in the order they were checked (dependencies first).
    pub bindings: Vec<BindingType>,
    pub facts: Facts,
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
    CheckResult { diagnostics, bindings, facts: std::mem::take(&mut c.facts) }
}
